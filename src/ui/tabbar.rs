use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, Vec2};

use crate::keymap::command::Target;
use crate::state::action::Action;
use crate::state::AppState;
use crate::user::menus::MenuId;

/// The narrowest a tab may be squeezed: the close affordance and nothing else.
/// Past this the name is gone anyway, so shrinking further would only be
/// throwing away the target you click to close it.
const SQUEEZED: f32 = 26.0;
/// Below this a tab has no room for a name, so it does not try to draw one.
const NAMED: f32 = 44.0;
/// The square you click to close a tab, and the air between it and the name.
/// The tab reserves exactly this much for it — it used to reserve half again
/// as much, which read as a hole between the title and the cross.
const CLOSE_BOX: f32 = 15.0;
const CLOSE_GAP: f32 = 3.0;
/// The buttons at the right-hand end: a new tab, and the window's close cross.
const BUTTON_W: f32 = 28.0;
/// Points of tab strip moved per wheel notch.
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
/// scrolls with the wheel rather than growing a bar of its own. A tab strip
/// with a scrollbar under it spends a third of its height saying how much of
/// itself is off screen, which is a thing you can see by looking at it.
///
/// The shape is the one every browser settled on: the active tab is a panel
/// with two rounded top corners in the document's own colour, continuous with
/// the text under it; the inactive ones are names on the chrome with a hairline
/// between neighbours, and they light up under the pointer. There is no box
/// drawn around a tab that is not the one you are in.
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
    let gap = metrics.tab_spacing;

    // The bar reads left to right: the tabs, the `+` that follows them, blank
    // bar, then the grip in the far corner beside the window's close cross. The
    // `+` travels with the last tab rather than sitting at the end of the bar —
    // it is the end of the row of tabs, not a corner control — while the grip
    // is a corner control and stays in the corner, where the title bar of a
    // window with a title bar would put it. So the gap between them is the part
    // that grows: what separates the row of tabs from the window's own buttons
    // is blank bar, and it is blank bar you can drag the window by as well.
    //
    // The buttons are centred on the *bar*, not on the padded rect the tabs
    // are laid out in. A tab is grown from the top down — its bottom edge has
    // to meet the document — so `tabbar_padding` is all at the top, and a
    // button centred inside that rect sits half the padding low. Nothing else
    // in the bar has a middle to disagree with, so it is the one that shows.
    let pad = metrics.tabbar_padding;
    let buttons_y = full.center().y - (pad.top - pad.bottom) * 0.5;
    let button = |left: f32| {
        Rect::from_center_size(
            Pos2::new(left + BUTTON_W * 0.5, buttons_y),
            Vec2::new(BUTTON_W, h),
        )
    };
    // The window's buttons, so they belong in the window's top-right corner —
    // and that corner is only this bar's when the sidebar is not standing in
    // it. With the sidebar on the right it draws them, in the same place on
    // screen, and this bar draws none: one window, one set of buttons, and they
    // do not move about as the sidebar is flipped.
    //
    // In the order a title bar has them, counted back from the corner: close in
    // it, then maximize, then minimize.
    // And none of them at all when the desktop is drawing the title bar: its
    // buttons are the window's, and a second set of ours under them would be
    // three icons that do what the three above them already do.
    let corner = (super::sidebar::window_buttons_shown(state)
        && !super::sidebar::owns_window_buttons(state))
    .then(|| {
        let at = |back: f32| {
            Rect::from_center_size(
                Pos2::new(full.right() - BUTTON_W * (back + 0.5), buttons_y),
                Vec2::new(BUTTON_W, h),
            )
        };
        [at(2.0), at(1.0), at(0.0)]
    });
    // Where the bar's own controls have to stop. The tabs never claim the room
    // the `+` and the grip need, so a bar full of tabs still has both of them.
    let tail = corner.map_or(full.right(), |buttons| buttons[0].left());
    let strip = Rect::from_min_max(
        full.left_top(),
        Pos2::new(
            (tail - BUTTON_W - metrics.tabbar_grip).max(full.left()),
            full.top() + h,
        ),
    );

    // What each tab would like to be, then what it gets. Shrinking is
    // proportional, so a bar of long names and short ones keeps looking like
    // one — and it stops at `SQUEEZED`, where the name is gone and only the
    // close target is left to preserve.
    let font = FontId::proportional(12.0);
    let reserved = metrics.tab_padding.horizontal() + CLOSE_BOX + CLOSE_GAP;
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
    let wanted: f32 = natural.iter().sum::<f32>() + count.saturating_sub(1) as f32 * gap;
    let room = strip.width();
    let squeeze = if wanted > room && wanted > 0.0 {
        room / wanted
    } else {
        1.0
    };
    let widths: Vec<f32> = natural
        .iter()
        .map(|w| (w * squeeze).max(SQUEEZED))
        .collect();

    // Past the squeeze the bar slides. `max` is what the wheel is allowed to
    // move it by, and the same number clamps the offset already stored — a tab
    // closing can leave the strip scrolled further than there is strip.
    let total: f32 = widths.iter().sum::<f32>() + count.saturating_sub(1) as f32 * gap;
    let max_scroll = (total - room).max(0.0);
    let scroll = state.win().tab_scroll.clamp(0.0, max_scroll);
    if state.win().tab_scroll != scroll {
        actions.push(Action::ScrollTabs {
            dx: 0.0,
            max: max_scroll,
        });
    }
    // Now that the tabs have a width and a scroll, the `+` has a place: hard
    // against the last tab while there is room, and against the end of the
    // strip once the tabs have filled it. The grip does not move with it — it
    // is measured back from the corner, so it is where it was last frame
    // however many tabs opened or closed.
    let after_tabs = (strip.left() + total - scroll).clamp(strip.left(), strip.right());
    let new_rect = button(after_tabs);
    let grip_rect = Rect::from_min_max(
        Pos2::new((tail - metrics.tabbar_grip).max(new_rect.right()), full.top()),
        Pos2::new(tail, full.top() + h),
    );

    if max_scroll > 0.0 {
        let over = ui
            .ctx()
            .pointer_latest_pos()
            .is_some_and(|p| strip.contains(p));
        if over {
            // Either axis: a wheel is how you move a strip that has no bar, and
            // a tilt wheel means the same thing here as a plain one.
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
                actions.push(Action::ScrollTabs {
                    dx: notches * SCROLL_PER_NOTCH,
                    max: max_scroll,
                });
            }
        }
    }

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

    // Tabs are painted through a painter clipped to the strip, so one scrolled
    // past the end slides under the buttons instead of over them.
    let painter = ui.painter().with_clip_rect(strip);
    let active = state.win().active_tab;
    // The one the pointer is carrying, if any: it is drawn last, over its
    // neighbours, and it follows the pointer rather than its slot.
    let mut carried: Option<(usize, Rect, egui::Response)> = None;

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
        if response.drag_started() {
            if let Some(pos) = response.interact_pointer_pos() {
                ui.data_mut(|d| d.insert_temp(grab_id, pos.x - rect.left()));
            }
        }
        let dragging = response.dragged();
        let rect = match (dragging, response.interact_pointer_pos()) {
            (true, Some(pos)) => {
                let grab = ui
                    .data(|d| d.get_temp::<f32>(grab_id))
                    .unwrap_or(width * 0.5);
                let rect =
                    Rect::from_min_size(Pos2::new(pos.x - grab, full.top()), Vec2::new(width, h));
                // While the pointer has it, *it* is where the tab is: the
                // animation is told so, with no time to take about it, so that
                // letting go eases from where the tab was let go of rather
                // than from wherever it would have slid to on its own.
                ui.ctx().animate_value_with_time(
                    ui.id().with(("tab_slot", tab.id)),
                    rect.left() + scroll - strip.left(),
                    0.0,
                );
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
            carried = Some((index, rect, response.clone()));
        } else if visible {
            actions.extend(paint_tab(
                state,
                ui,
                &painter,
                &font,
                index,
                rect,
                strip,
                active == Some(index),
                false,
                &response,
            ));

            // The hairline browsers draw between two tabs neither of which is
            // the one you are in: it is what makes a row of names read as a
            // row of tabs without a box around every one of them.
            let quiet = |i: usize| {
                active != Some(i)
                    && !ui
                        .ctx()
                        .is_being_dragged(ui.id().with(("tab", state.win().tabs[i].id)))
            };
            if index + 1 < count && quiet(index) && quiet(index + 1) && !response.hovered() {
                let at = rect.right() + gap * 0.5;
                painter.line_segment(
                    [
                        Pos2::new(at, rect.top() + h * 0.28),
                        Pos2::new(at, rect.bottom() - h * 0.28),
                    ],
                    Stroke::new(1.0, theme.border),
                );
            }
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

        // Let go of outside the window: the tab leaves with everything it was —
        // its carets, its selection, where it was scrolled to — for whichever
        // window it was dropped on, or a window of its own when that was the
        // desktop. Which of the two it is takes a moment to find out, so the
        // gesture only says that it happened; `drop_tab` resolves it like every
        // other gesture here.
        if response.drag_stopped() {
            ui.data_mut(|d| d.remove::<f32>(grab_id));
            let outside = response
                .interact_pointer_pos()
                .is_some_and(|p| !ui.ctx().viewport_rect().contains(p));
            if outside {
                let dropped =
                    crate::keymap::Command::DropTab.to_action_for(state, &Target::Tab(index));
                actions.extend(dropped);
            }
        }
    }

    // The carried one, over the top of the row it came out of, and only then
    // asked where it belongs now: reordering off the *floating* rect rather
    // than off the slot is what makes the neighbours move out of the way while
    // the pointer is still travelling.
    if let Some((index, rect, response)) = carried {
        actions.extend(paint_tab(
            state, ui, &painter, &font, index, rect, strip, true, true, &response,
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

    // A hairline under the whole bar, broken by the active tab: the browsers'
    // trick for saying the tab you are in and the text below it are one thing.
    let base = full.top() + h - 0.5;
    let mut cut = (0.0, 0.0);
    if let Some(index) = active {
        let x = ui.ctx().animate_value_with_time(
            ui.id().with(("tab_slot", state.win().tabs[index].id)),
            slots[index],
            SLIDE,
        ) - scroll
            + strip.left();
        cut = (x, x + widths[index]);
    }
    for (from, to) in [(full.left(), cut.0), (cut.1, full.right())] {
        if to > from {
            painter.line_segment(
                [Pos2::new(from, base), Pos2::new(to, base)],
                Stroke::new(1.0, theme.border),
            );
        }
    }

    // Whatever is left of the strip between the `+` and the grip, and the grip
    // itself, are this window's title bar: there is no other one, so dragging
    // blank tab bar drags the window, the way dragging blank title bar does in
    // every program that has a title bar. This is the separator that grows —
    // the room the tabs did not take — and the grip past it is *always* there,
    // however many tabs are open, because a window with nowhere left to grab is
    // a window that cannot be moved.
    let blank = Rect::from_min_max(
        Pos2::new(new_rect.right(), full.top()),
        Pos2::new(grip_rect.left(), full.top() + h),
    );
    let mut grip_hovered = false;
    for (rect, id) in [(blank, "tabbar_blank"), (grip_rect, "tabbar_grip")] {
        if rect.width() <= 0.0 {
            continue;
        }
        let response = ui.interact(rect, ui.id().with(id), Sense::click_and_drag());
        // The left button only: the right one opens the menu below, and a
        // right-press that wandered a pixel would otherwise hand the window to
        // the compositor to drag while the menu was coming up.
        if response.drag_started_by(egui::PointerButton::Primary) {
            actions.push(Action::DragWindow(state.win().id));
            crate::ui::handed_over_drag(ui.ctx());
        }
        // The grip is a control, not a gap, so it answers the pointer the way
        // the icons beside it do: a wash behind it, and the hand that says this
        // is the thing you take hold of to move the window.
        if id == "tabbar_grip" && (response.hovered() || response.dragged()) {
            grip_hovered = true;
            ui.ctx().set_cursor_icon(if response.dragged() {
                egui::CursorIcon::Grabbing
            } else {
                egui::CursorIcon::Grab
            });
        }
        // Double-clicking the empty end of the strip is how every tabbed
        // program asks for one more tab, so it resolves `new_file` rather than
        // reaching for the action the `+` button happens to use.
        if response.double_clicked() {
            actions.extend(crate::keymap::Command::NewFile.to_action(state));
        }
        // And right-clicking it is the same menu a tab has. `Target::None`
        // rather than a tab index: nothing here was pointed at, so every entry
        // falls back to the active tab, and the ones that need a tab when
        // there is none take themselves out.
        super::context_menu::attach(state, &response, MenuId::Tab, Target::None, &mut actions);
    }
    // What makes the grip read as a grip rather than as a gap: the drag handle
    // every toolkit draws, from the same icon font as the buttons beside it —
    // it used to be two hairlines this file painted itself, which is the one
    // mark in the chrome that was nobody's glyph.
    if grip_rect.width() >= 12.0 {
        let square = Rect::from_center_size(
            Pos2::new(grip_rect.center().x, buttons_y),
            Vec2::splat(metrics.icon_button.min(grip_rect.width())),
        );
        if grip_hovered {
            ui.painter().rect_filled(
                square,
                crate::user::theme::rounding(metrics.row_rounding),
                theme.chrome_active.gamma_multiply(0.7),
            );
        }
        ui.painter().text(
            square.center(),
            Align2::CENTER_CENTER,
            super::icon::DRAG,
            FontId::proportional(metrics.icon_size),
            if grip_hovered {
                theme.text
            } else {
                theme.text_dim.gamma_multiply(0.7)
            },
        );
    }

    if super::button::icon_at(
        state,
        ui,
        new_rect,
        ui.id().with("tabbar_new"),
        super::icon::ADD,
        "New tab",
    )
    .clicked()
    {
        actions.push(Action::NewFile);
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
    strip: Rect,
    active: bool,
    carried: bool,
    response: &egui::Response,
) -> Vec<Action> {
    let mut actions = Vec::new();
    let theme = state.theme();
    let metrics = &theme.metrics;
    let tab = &state.win().tabs[index];
    let cx = super::Ctx {
        state,
        tab: Some(tab.id),
        is_active_tab: false,
    };
    let title = tab.content.title(&cx);
    let dirty = tab.content.is_dirty(&cx);
    let rounding = crate::user::theme::top_rounding(metrics.tab_rounding);

    // The panel shape, and only for the tab that has one. An inactive tab is a
    // name on the bar until the pointer arrives, which is what stops a row of
    // eight tabs from being a row of eight boxes.
    if active || carried {
        if carried {
            // Lifted: a shadow under it, so it reads as being above the row it
            // came out of rather than as having changed colour.
            painter.rect_filled(
                rect.translate(Vec2::new(0.0, 1.0)),
                rounding,
                Color32::from_black_alpha(60),
            );
        }
        // The document's colour, lit a little: the tab you are in is the one
        // thing on the bar that is *in force*, and at exactly `bg` it says so
        // only by its shape. Towards white rather than towards the text,
        // because "brighter" has to mean brighter in both directions — a lift
        // towards the text colour would darken this tab in a light scheme,
        // which is the opposite mark. It is a few percent, so the tab still
        // reads as continuous with the document under it.
        painter.rect_filled(rect, rounding, theme.bg.lerp_to_gamma(Color32::WHITE, 0.06));
        // The line along the top that says which tab you are in. Not the
        // accent: a bar of grey names with one sky-blue stripe in it reads as a
        // warning, and the stripe is not information — the panel shape under it
        // already says which tab is active. So it is the tab's own colour,
        // lifted towards the text just enough to be a highlight on the edge
        // rather than a mark on it.
        painter.rect_filled(
            Rect::from_min_size(rect.left_top(), Vec2::new(rect.width(), 2.0)),
            crate::user::theme::top_rounding(metrics.tab_rounding),
            theme.bg.lerp_to_gamma(theme.text, 0.28),
        );
    } else if response.hovered() {
        painter.rect_filled(rect, rounding, theme.chrome_active);
    }

    // The close affordance sits against the tab's right padding, and the name
    // stops one gap short of it — no reserve wider than the thing reserved.
    //
    // Its middle is the *bar's* middle, the one the `+` and the window's cross
    // are centred on, and not the middle of the tab: `tabbar_padding` is all at
    // the top, so a tab is the padded rect and its centre sits half that padding
    // low. Centring on the tab put every close cross a point and a half below
    // the row of buttons beside it.
    let pad = metrics.tabbar_padding;
    let close_center = Pos2::new(
        rect.right() - metrics.tab_padding.right - CLOSE_BOX * 0.5,
        rect.center().y - (pad.top - pad.bottom) * 0.5,
    );
    // Two rects around the same centre: the one the affordance is *drawn* in,
    // which is what the name has to stop short of, and the slightly larger one
    // the pointer is tested against. The name used to stop short of the hit
    // box, which is 3 points wider than anything ever drawn in it — so every
    // tab lost 1.5 points of its title to a target nobody can see, and the
    // `reserved` width the strip is laid out with was quietly a lie.
    let close_box = Rect::from_center_size(close_center, Vec2::splat(CLOSE_BOX));
    let close_hit = Rect::from_center_size(close_center, Vec2::splat(CLOSE_BOX + 3.0));
    let close_hovered = ui
        .input(|i| i.pointer.hover_pos())
        .map(|p| close_hit.contains(p) && strip.contains(p))
        .unwrap_or(false);

    if rect.width() >= NAMED {
        let label_rect = Rect::from_min_max(
            rect.left_top() + Vec2::new(metrics.tab_padding.left, metrics.tab_padding.top),
            Pos2::new(
                close_box.left() - CLOSE_GAP,
                rect.bottom() - metrics.tab_padding.bottom,
            ),
        );
        painter
            .with_clip_rect(label_rect.intersect(strip))
            .text(
                // The same middle the cross beside it is on, so a tab's name,
                // its close cross and the buttons at the end of the bar all sit
                // on one line.
                Pos2::new(label_rect.left(), close_center.y),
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
            crate::user::theme::rounding(metrics.row_rounding),
            theme.chrome_active,
        );
        cross(painter, close_center, theme.text);
    } else if dirty {
        painter.circle_filled(close_center, 3.5, theme.accent);
    } else if response.hovered() {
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
