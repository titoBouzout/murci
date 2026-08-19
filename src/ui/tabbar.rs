use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Vec2};

use crate::keymap::command::Target;
use crate::state::action::Action;
use crate::state::AppState;
use crate::user::menus::MenuId;

/// Below this a tab has no room for a name, so it does not try to draw one.
const NAMED: f32 = 44.0;
/// The square you click to close a tab — and the square the dot showing it is
/// unsaved is drawn in, since the two take turns in one place. The tab reserves
/// exactly this much for it and no more, which is what stops a hole opening
/// between the title and the cross.
///
/// The air on each side of that square is `tab_padding.right`, both sides the
/// same: the mark is a thing inside the tab, and a thing inside a box sits at
/// an equal distance from what is beside it and from the edge it is against.
/// It used to be 3 points from the name and a padding from the edge, so the
/// dot and the cross rode against the right-hand side of every tab.
const CLOSE_BOX: f32 = 15.0;
/// The buttons at the right-hand end: the folder list and the window's own.
/// The settings window's title bar counts its corner in the same squares, so
/// the three buttons are in the same place in both — a window's corner is a
/// window's corner whatever is under it.
pub const BUTTON_W: f32 = 28.0;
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
/// When the tabs do not fit they *shrink*, all of them together, down to the
/// width of their own close button; only past that does the bar scroll, and it
/// scrolls to keep the tab you are in on screen rather than growing a bar of
/// its own. A tab strip with a scrollbar under it spends a third of its height
/// saying how much of itself is off screen, which is a thing you can see by
/// looking at it. The wheel over the bar moves between tabs — the strip is a
/// row of tabs, so turning the wheel on it walks the row, and the scroll
/// follows because the tab you land on is brought into view.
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
pub fn ui(state: &AppState, ui: &mut egui::Ui) -> Vec<Action> {
    let mut actions = Vec::new();
    let theme = state.theme();
    let metrics = &theme.metrics;
    let full = ui.max_rect();
    let count = state.win().tabs.len();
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
    let flush = super::fills_screen(ui);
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
    let window_buttons = super::sidebar::window_buttons_shown(state);
    let at = |back: f32| {
        Rect::from_center_size(
            Pos2::new(full.right() - BUTTON_W * (back + 0.5), buttons_y),
            Vec2::new(BUTTON_W, h),
        )
    };
    // The gear sits beside the folder list, one place further from the corner:
    // the two of them are what this bar carries about the *program* rather
    // than about the document, and the window's own three buttons stay in the
    // corner where a title bar would have put them.
    let corner_first = if window_buttons { 3.0 } else { 0.0 };
    let settings = Some(at(corner_first + 1.0));
    let folders = Some(at(corner_first));
    let corner = window_buttons.then(|| [at(2.0), at(1.0), at(0.0)]);
    // Where the row of tabs has to stop. The tabs never claim the blank the
    // grip needs, so a bar full of tabs is still a window you can move.
    let tail = settings
        .or(folders)
        .or(corner.map(|buttons| buttons[0]))
        .map_or(full.right(), |first| first.left());
    let strip = Rect::from_min_max(
        full.left_top(),
        Pos2::new(
            (tail - metrics.tabbar_grip).max(full.left()),
            full.top() + h,
        ),
    );

    // The narrowest a tab may be squeezed: the width at which the close
    // affordance is exactly centred in it. The cross is drawn against the
    // right-hand padding, so its middle is the tab's middle when the tab is
    // twice the distance from that middle to its right edge — padding, then
    // half the box. Shrink past that and the last thing left on the tab is a
    // cross sitting off to one side of it, which reads as a tab that has been
    // cut in half rather than as a button. So this is the floor, and past it
    // the strip scrolls.
    //
    // Plus the border, which is not part of the tab's face: what is squeezed
    // down to a close box is what the user sees, and the strip beside it is the
    // gap in another guise.
    let squeezed = CLOSE_BOX + metrics.tab_padding.right * 2.0 + border;

    // What each tab would like to be, then what it gets. Shrinking is
    // proportional, so a bar of long names and short ones keeps looking like
    // one — and it stops at `squeezed`, where the name is gone and only the
    // close target is left to preserve.
    let font = FontId::proportional(11.0);
    // The name's own width, plus the padding at both ends, plus the close
    // square and the air before it — which is a padding too, so the mark is
    // spaced the same from the name as from the edge.
    // — and the border, so a tab is the same width whether the air beside it is
    // outside it or inside it.
    let reserved =
        metrics.tab_padding.horizontal() + CLOSE_BOX + metrics.tab_padding.right + border;
    let natural: Vec<f32> = state
        .win()
        .tabs
        .iter()
        .map(|tab| {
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
    let room = strip.width();
    let gaps = count.saturating_sub(1) as f32 * gap;
    // The room the tabs themselves have, once the air between them is paid for.
    let avail = (room - gaps).max(0.0);
    let total_natural: f32 = natural.iter().sum();
    // One scale for all of them — except the ones that have already reached the
    // floor, which stop paying and leave the rest to make up the difference.
    // Scaling everything by one factor and then clamping the short ones up, the
    // way this used to, quietly *adds* width back: the bar overflows and starts
    // scrolling while there is still slack in the long tabs to give. So the
    // floored ones are taken out of the sum and the factor is worked out again,
    // until no more of them hit the floor. That is at most one pass per tab in
    // this window, and it lands on a row that fills the strip exactly — the
    // scroll begins at the frame the last tab reaches the floor, and not one
    // pixel of resizing before it.
    let mut floored = vec![false; count];
    let mut scale = 1.0f32;
    if total_natural > avail && total_natural > 0.0 {
        scale = avail / total_natural;
        loop {
            let (mut fixed, mut free, mut caught) = (0.0, 0.0, false);
            for index in 0..count {
                if !floored[index] && natural[index] * scale < squeezed {
                    floored[index] = true;
                    caught = true;
                }
                match floored[index] {
                    true => fixed += squeezed,
                    false => free += natural[index],
                }
            }
            if !caught {
                break;
            }
            scale = match free > 0.0 {
                true => ((avail - fixed) / free).max(0.0),
                false => 0.0,
            };
        }
    }
    let widths: Vec<f32> = natural
        .iter()
        .zip(&floored)
        .map(|(w, &floor)| match floor {
            true => squeezed,
            false => w * scale,
        })
        .collect();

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

    let active = state.win().active_tab;
    // Past the squeeze the bar slides. `max_scroll` is how far there is to
    // slide, and it also clamps the offset already stored — a tab closing can
    // leave the strip scrolled further than there is strip.
    let total: f32 = widths.iter().sum::<f32>() + count.saturating_sub(1) as f32 * gap;
    let max_scroll = (total - room).max(0.0);
    let mut scroll = state.win().tab_scroll.clamp(0.0, max_scroll);
    // And the tab you are in is on screen, always. Nothing else writes the
    // offset — the wheel switches tabs rather than sliding the strip — so this
    // is not a scroll fighting the user's: it is the whole of what the offset
    // means. Selecting a tab from the palette, from a chord, or by walking the
    // row with the wheel brings the strip to it, by the least it can move: to
    // its left edge when it is off the left, to its right edge when it is off
    // the right, and not at all when it is already between them.
    //
    // Off the exact slots, not the animated ones, so a tab still sliding into
    // place is revealed where it is going rather than where it is.
    if let Some(index) = active {
        let (left, right) = (slots[index], slots[index] + widths[index]);
        scroll = scroll.min(left).max(right - room).clamp(0.0, max_scroll);
    }
    if state.win().tab_scroll != scroll {
        actions.push(Action::ScrollTabs {
            dx: scroll - state.win().tab_scroll,
            max: max_scroll,
        });
    }
    // Where the row of tabs ends on screen: hard against the last tab while
    // there is room, and against the end of the strip once the tabs have
    // filled it. Everything past it is blank bar.
    let after_tabs = (strip.left() + total - scroll).clamp(strip.left(), strip.right());

    // The wheel over the bar walks the row. A tab strip is a row of one thing,
    // and a wheel on a row of one thing moves you along it — the same gesture
    // every tabbed program answers this way — so it resolves `next_tab` and
    // `prev_tab` rather than nudging the offset: what the user is choosing is a
    // tab, and the strip sliding to show it is the consequence, above.
    if count > 1 {
        let over = ui.ctx().pointer_latest_pos().is_some_and(|p| full.contains(p));
        if over {
            // Either axis: a tilt wheel means the same thing here as a plain
            // one, and both of them mean "the next tab along".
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
            // A notch is a tab, and a device that reports fractions of one is
            // remembered until it has turned a whole one — a trackpad otherwise
            // either does nothing or flies through the row, depending on how
            // its points divide. At most one step a frame, because the two tabs
            // a fast flick would cross resolve from the same state and would be
            // the same tab twice.
            let step = ui.data_mut(|d| {
                let acc = d.get_temp_mut_or_default::<f32>(ui.id().with("tab_wheel"));
                // A turn the other way starts again rather than paying off what
                // was left of the last one.
                if *acc != 0.0 && notches != 0.0 && acc.signum() != notches.signum() {
                    *acc = 0.0;
                }
                *acc += notches;
                let step = acc.trunc().clamp(-1.0, 1.0);
                *acc -= acc.trunc();
                step
            });
            let command = match step {
                s if s > 0.0 => Some(crate::keymap::Command::NextTab),
                s if s < 0.0 => Some(crate::keymap::Command::PrevTab),
                _ => None,
            };
            if let Some(command) = command {
                actions.extend(command.to_action(state));
            }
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

    for index in 0..count {
        let tab = &state.win().tabs[index];
        let width = widths[index];
        // Only the slide is animated. Everything else about where a tab is —
        // the squeeze, the scroll — is exact, this frame, like the rest of the
        // state: `animate_value_with_time` keyed by the tab's own id, so a tab
        // closing takes its animation with it.
        let x = ui.ctx().animate_value_with_time(
            ui.id().with(("tab_slot", tab.id)),
            slots[index],
            SLIDE,
        ) - scroll
            + strip.left();
        let rect = Rect::from_min_size(Pos2::new(x, full.top()), Vec2::new(width, h));

        let response = ui.interact(
            rect.intersect(strip),
            ui.id().with(("tab", tab.id)),
            Sense::click_and_drag(),
        );

        // A dragged tab is held where it was picked up, so the pointer stays on
        // the same part of it however far it travels.
        let grab_id = ui.id().with(("tab_grab", tab.id));
        if response.drag_started()
            && let Some(pos) = response.interact_pointer_pos() {
                ui.data_mut(|d| d.insert_temp(grab_id, pos.x - rect.left()));
            }
        let dragging = response.dragged();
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
        let detached = away > detach;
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
                        ui.id().with(("tab_slot", tab.id)),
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
            actions.extend(carrying(state, ui, &response, detached));
        } else if visible {
            actions.extend(paint_tab(
                state,
                ui,
                &painter,
                &font,
                index,
                rect,
                strip,
                border,
                active == Some(index),
                false,
                &response,
            ));

        }

        super::context_menu::attach(
            state,
            &response,
            MenuId::Tab,
            Target::Tab(index),
            &mut actions,
        );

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
        // Detached but still over this window it goes to a window of its own,
        // now: the pointer has taken it out of the row — that is what the ghost
        // following it says — and the window it is over is the one it came out
        // of, which is the one place a drop cannot mean "put it there". So
        // pulling a tab into the middle of the screen tears it off, without
        // having to carry it over the window's edge to say so. `TearOffTab`,
        // the same command the menu has, which takes itself out for the only
        // tab of a window: tearing that one off would leave an empty shell
        // behind and a new window saying exactly what this one already said.
        if response.drag_stopped() {
            ui.data_mut(|d| d.remove::<f32>(grab_id));
            // Nothing is in the air any more, whichever way this ends: the
            // windows that were lit go dark on this frame rather than on the
            // one the drop happens to resolve on, which can be a few later.
            if state.carrying().is_some() {
                actions.push(Action::Carrying(None));
            }
            let outside = response
                .interact_pointer_pos()
                .is_some_and(|p| !ui.ctx().viewport_rect().contains(p));
            let command = match (outside, detached) {
                (true, _) => Some(crate::keymap::Command::DropTab),
                (false, true) => Some(crate::keymap::Command::TearOffTab),
                (false, false) => None,
            };
            if let Some(command) = command {
                actions.extend(command.to_action_for(state, &Target::Tab(index)));
            }
        }
    }

    // The carried one, over the top of the row it came out of, and only then
    // asked where it belongs now: reordering off the *floating* rect rather
    // than off the slot is what makes the neighbours move out of the way while
    // the pointer is still travelling.
    if let Some((index, rect, response)) = carried {
        actions.extend(paint_tab(
            state, ui, &painter, &font, index, rect, strip, border, true, true, &response,
        ));
        let centre = rect.center().x + scroll - strip.left();
        // Its neighbour's slot, measured the same way. One step per frame,
        // which is all a pointer can cross in one anyway, and it keeps the
        // reorder a single swap rather than a search.
        if index > 0 && centre < slots[index - 1] + widths[index - 1] * 0.5 {
            actions.push(Action::MoveTab { from: index, to: index - 1 });
        } else if index + 1 < count && centre > slots[index + 1] + widths[index + 1] * 0.5 {
            actions.push(Action::MoveTab { from: index, to: index + 1 });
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
        actions.extend(super::carried(
            ui.ctx(),
            state.win().id,
            rect,
            pointer,
            super::GhostPayload {
                what: super::Carrying::Tab(index),
                // The file, for anybody who is not us — a tab dropped on a
                // file manager is the file it is showing. A buffer with no
                // path is not a file anywhere and says nothing; it still moves
                // between our own windows, which never needed to be told.
                paths: state
                    .win()
                    .tabs
                    .get(index)
                    .and_then(|tab| state.doc_of(tab.id))
                    .and_then(|doc| doc.path.clone())
                    .into_iter()
                    .collect(),
            },
            |painter, rect| {
                paint_tab(
                    state, ui, painter, &font, index, rect, rect, border, true, true, &response,
                )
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
        Pos2::new(after_tabs, full.top()),
        Pos2::new(tail, full.top() + h),
    );
    if blank.width() > 0.0 {
        let response = ui.interact(blank, ui.id().with("tabbar_blank"), Sense::click_and_drag());
        // The left button only: the right one opens the menu below, and a
        // right-press that wandered a pixel would otherwise hand the window to
        // the compositor to drag while the menu was coming up.
        if response.drag_started_by(egui::PointerButton::Primary) {
            actions.push(Action::DragWindow(state.win().id));
            crate::ui::handed_over_drag(ui.ctx());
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
        super::context_menu::attach(state, &response, MenuId::Tab, Target::None, &mut actions);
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
            ui.id().with("tabbar_settings"),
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
            ui.id().with("tabbar_folders"),
            super::icon::FOLDERS,
            "Folders",
            |ui| actions.extend(super::sidebar::folders_menu(state, ui)),
        );
    }
    // The window's own buttons, when this bar is the one holding the corner. A
    // window with no title bar of its own has to put them somewhere, and it is
    // the top-right of the window wherever the sidebar happens to be.
    //
    // Which mark the middle one wears is asked of the viewport every frame —
    // the window manager is the one that knows whether the window is maximized,
    // and it is not only this button that can have maximized it.
    if let Some([minimize, maximize, close]) = corner {
        let maximized = ui.ctx().input(|i| i.viewport().maximized).unwrap_or(false);
        let (icon, tip) = match maximized {
            true => (super::icon::RESTORE, "Restore window"),
            false => (super::icon::MAXIMIZE, "Maximize window"),
        };
        for (rect, id, icon, tip, action) in [
            (
                minimize,
                "tabbar_minimize",
                super::icon::MINIMIZE,
                "Minimize window",
                Action::MinimizeWindow(state.win().id),
            ),
            (
                maximize,
                "tabbar_maximize",
                icon,
                tip,
                Action::MaximizeWindow(state.win().id),
            ),
            (
                close,
                "tabbar_close",
                super::icon::CLOSE,
                "Close window",
                Action::CloseWindow(state.win().id),
            ),
        ] {
            if super::button::icon_at(state, ui, rect, ui.id().with(id), icon, tip).clicked() {
                actions.push(action);
            }
        }
    }

    actions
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
fn carrying(
    state: &AppState,
    ui: &egui::Ui,
    response: &egui::Response,
    detached: bool,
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
    let can_leave = match outside {
        true => state.tab_can_leave(),
        false => state.win().tabs.len() > 1,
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

/// The close glyph, centred on the mark itself.
///
/// `painter.text(.., CENTER_CENTER, ..)` centres a glyph's *line box* — ascent
/// and descent, sized for letters with tails — and the cross is a small mark
/// floating inside that box, so the two centres are not the same point. The dot
/// that takes its place while a tab is dirty has no such box, and the pair
/// disagreed by about a pixel. `mesh_bounds` is where the ink actually is, so
/// the glyph is offset by the difference and the two marks share a centre.
fn cross(painter: &egui::Painter, center: Pos2, color: Color32) {
    let galley = painter.layout_no_wrap(
        super::icon::CLOSE.to_string(),
        FontId::proportional(11.0),
        color,
    );
    // A glyph with no ink — a font that has not loaded the icon — has nothing
    // to centre on; the line box is the best guess left.
    let ink = match galley.mesh_bounds.is_positive() {
        true => galley.mesh_bounds.center().to_vec2(),
        false => galley.rect.center().to_vec2(),
    };
    painter.galley(center - ink, galley, color);
}

/// How far a caption has to move down to be centred on its letters rather than
/// on the line box they are laid out in.
///
/// The box carries the font's descent under every name, and most file names
/// have nothing in it: centring the box leaves the letters sitting high in the
/// tab, with a band of air below them that reads as padding somebody typed in.
///
/// Measured off a fixed letter and never off the title itself — the same reason
/// `cross` centres on ink but a *name* may not: two tabs, one called `page.tsx`
/// and one called `main.rs`, would otherwise put their names on two different
/// lines because one has a descender in it and the other has not.
fn cap_drop(painter: &egui::Painter, font: &FontId) -> f32 {
    let galley = painter.layout_no_wrap("H".to_owned(), font.clone(), Color32::WHITE);
    // A font that has not loaded has no ink to measure; the line box is then
    // the only answer there is.
    match galley.mesh_bounds.is_positive() {
        true => galley.rect.center().y - galley.mesh_bounds.center().y,
        false => 0.0,
    }
}

/// One tab: its shape, its name, and the affordance that closes it.
///
/// Split out so the tab under the pointer can be painted after its neighbours
/// instead of underneath them, without a second copy of what a tab looks like.
#[allow(clippy::too_many_arguments)]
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
        painter.rect_filled(face, rounding, theme.bg.lerp_to_gamma(Color32::WHITE, 0.03));
        // The line along the top that says which tab you are in: the accent,
        // most of the way back towards the tab's own colour. The accent at full
        // strength is a sky-blue stripe on a bar of grey names and reads as a
        // warning; a third of the way there is the same colour saying the same
        // thing quietly, and it is still the accent — it moves when
        // `colors.json` moves it, rather than being a grey that happens to sit
        // where the accent used to.
        painter.rect_filled(
            Rect::from_min_size(face.left_top(), Vec2::new(face.width(), 2.0)),
            metrics.top_rounding(metrics.tab_rounding),
            theme.bg.lerp_to_gamma(theme.accent, 0.35),
        );
    } else {
        painter.rect_filled(
            face,
            rounding,
            match response.hovered() {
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
        Pos2::new(face.right() - metrics.tab_padding.right - CLOSE_BOX * 0.5, content_y);
    // Two rects around the same centre: the one the affordance is *drawn* in,
    // which is what the name has to stop short of, and the slightly larger one
    // the pointer is tested against. The name used to stop short of the hit
    // box, which is 3 points wider than anything ever drawn in it — so every
    // tab lost 1.5 points of its title to a target nobody can see, and the
    // `reserved` width the strip is laid out with was quietly a lie.
    let close_box = Rect::from_center_size(close_center, Vec2::splat(CLOSE_BOX));
    let close_hit = Rect::from_center_size(close_center, Vec2::splat(CLOSE_BOX + 3.0));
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
        painter
            .with_clip_rect(label_rect.intersect(clip))
            .text(
                // The same middle the cross beside it is on, so a tab's name,
                // its close cross and the buttons at the end of the bar all sit
                // on one line — plus the drop that centres the letters rather
                // than the box they are laid out in.
                Pos2::new(label_rect.left(), close_center.y + cap_drop(painter, font)),
                Align2::LEFT_CENTER,
                &title,
                font.clone(),
                if active { theme.text } else { theme.text_dim },
            );
    }

    // A dot while dirty, an × on hover — and the × wins, because a dirty tab
    // is the one you most need to be able to close.
    //
    // The two take turns in one place, so they have to land in the same place:
    // a cross that sits a pixel above the dot it replaced reads as the tab
    // twitching under the pointer. `cross` centres the glyph on its own ink
    // rather than on its line box, which is a taller thing than the mark drawn
    // in it and is what put the two a pixel apart.
    if close_hovered {
        painter.rect_filled(
            close_hit,
            metrics.rounding(metrics.row_rounding),
            theme.chrome_active,
        );
        cross(painter, close_center, theme.text);
    } else if dirty {
        painter.circle_filled(close_center, 3.5, theme.accent);
    } else if response.hovered() && face.width() >= NAMED {
        // The dim cross the rest of the tab's hover brings up, but only while
        // the tab is wide enough to have a name beside it. Squeezed past that
        // the tab *is* the close box: a cross appearing the moment the pointer
        // crosses any part of it is a tab that turns into a delete button under
        // the pointer, and the click that was meant to select it lands a pixel
        // from the one that closes it. So a squeezed tab shows the cross only
        // when the pointer is actually on the cross, where the plate behind it
        // says what a click will do.
        cross(painter, close_center, theme.text_dim);
    }

    if let Some(hover) = tab.content.tooltip(&cx) {
        super::tooltip::on(state, response, hover);
    }

    if response.clicked() {
        if close_hovered {
            actions.push(Action::CloseTab(index));
        } else {
            actions.push(Action::SelectTab(index));
        }
    }

    actions
}
