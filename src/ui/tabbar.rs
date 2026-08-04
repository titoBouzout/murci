use egui::{Align2, FontId, Pos2, Rect, Sense, Vec2};

use crate::keymap::command::Target;
use crate::state::action::Action;
use crate::state::AppState;
use crate::user::menus::MenuId;

use super::Ctx;

/// The narrowest a tab may be squeezed: the close affordance and nothing else.
/// Past this the name is gone anyway, so shrinking further would only be
/// throwing away the target you click to close it.
const SQUEEZED: f32 = 28.0;
/// Below this a tab has no room for a name, so it does not try to draw one.
const NAMED: f32 = 46.0;
/// The buttons at the right-hand end: a new tab, and the window's close cross.
const BUTTON_W: f32 = 30.0;
/// Points of tab strip moved per wheel notch.
const SCROLL_PER_NOTCH: f32 = 60.0;

/// Horizontal tab strip: dirty markers, close buttons, drag reordering — and
/// no scrollbar.
///
/// When the tabs do not fit they *shrink*, all of them together, down to the
/// width of their own close button; only past that does the bar scroll, and it
/// scrolls with the wheel rather than growing a bar of its own. A tab strip
/// with a scrollbar under it spends a third of its height saying how much of
/// itself is off screen, which is a thing you can see by looking at it.
///
/// Everything here is proportional to the tabs in this window — what is on
/// screen — and never to the documents behind them.
pub fn ui(state: &AppState, ui: &mut egui::Ui) -> Vec<Action> {
    let mut actions = Vec::new();
    let theme = &state.theme;
    let metrics = &theme.metrics;
    let full = ui.max_rect();
    let count = state.win().tabs.len();
    // Everything in the strip is the strip's height, less whatever
    // `theme.json` asked to be left around it.
    let h = (full.height() - metrics.tabbar_padding.vertical()).max(1.0);
    // What a tab is worth when there is room, between the two the theme names.
    let (natural_min, natural_max) = (metrics.tab_min_width, metrics.tab_max_width);
    let gap = metrics.tab_spacing;

    // The right-hand end belongs to the buttons; the tabs get what is left.
    let close_rect = Rect::from_min_size(
        Pos2::new(full.right() - BUTTON_W, full.top()),
        Vec2::new(BUTTON_W, h),
    );
    let new_rect = Rect::from_min_size(
        Pos2::new(close_rect.left() - BUTTON_W, full.top()),
        Vec2::new(BUTTON_W, h),
    );
    let strip = Rect::from_min_max(
        full.left_top(),
        Pos2::new(new_rect.left().max(full.left()), full.top() + h),
    );

    // What each tab would like to be, then what it gets. Shrinking is
    // proportional, so a bar of long names and short ones keeps looking like
    // one — and it stops at `SQUEEZED`, where the name is gone and only the
    // close target is left to preserve.
    let font = FontId::proportional(12.5);
    let natural: Vec<f32> = state
        .win()
        .tabs
        .iter()
        .map(|tab| {
            let cx = Ctx {
                state,
                tab: Some(tab.id),
                is_active_tab: false,
            };
            let title = tab.content.title(&cx);
            let text_w = ui
                .ctx()
                .fonts_mut(|f| title.chars().map(|c| f.glyph_width(&font, c)).sum::<f32>());
            (text_w + metrics.tab_padding.horizontal() + 30.0).clamp(natural_min, natural_max)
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

    // Tabs are painted through a painter clipped to the strip, so one scrolled
    // past the end slides under the buttons instead of over them.
    let painter = ui.painter().with_clip_rect(strip);
    let mut x = strip.left() - scroll;
    for index in 0..count {
        let width = widths[index];
        let rect = Rect::from_min_size(Pos2::new(x, full.top()), Vec2::new(width, h));
        x += width + gap;
        // Entirely off either end: nothing to draw, and nothing to interact
        // with either — the cost of the bar is the tabs you can see.
        if !rect.intersects(strip) {
            continue;
        }

        let tab = &state.win().tabs[index];
        let cx = Ctx {
            state,
            tab: Some(tab.id),
            is_active_tab: false,
        };
        let title = tab.content.title(&cx);
        let dirty = tab.content.is_dirty(&cx);
        let active = state.win().active_tab == Some(index);
        let response = ui.interact(
            rect.intersect(strip),
            ui.id().with(("tab", tab.id)),
            Sense::click_and_drag(),
        );

        let bg = if active {
            theme.bg
        } else if response.hovered() {
            theme.chrome_active
        } else {
            theme.chrome
        };
        painter.rect_filled(rect, crate::user::theme::rounding(metrics.tab_rounding), bg);
        if active {
            painter.rect_filled(
                Rect::from_min_size(rect.left_top(), Vec2::new(rect.width(), 2.0)),
                0.0,
                theme.accent,
            );
        }

        if width >= NAMED {
            let label_rect = Rect::from_min_max(
                rect.left_top() + Vec2::new(metrics.tab_padding.left, metrics.tab_padding.top),
                rect.right_bottom()
                    - Vec2::new(metrics.tab_padding.right + 16.0, metrics.tab_padding.bottom),
            );
            painter
                .with_clip_rect(label_rect.intersect(strip))
                .text(
                    label_rect.left_center(),
                    Align2::LEFT_CENTER,
                    &title,
                    font.clone(),
                    if active { theme.text } else { theme.text_dim },
                );
        }

        // Close affordance: a dot while dirty, an × on hover.
        let close_center = rect.right_center() - Vec2::new(metrics.tab_padding.right + 5.0, 0.0);
        let close_hit = Rect::from_center_size(close_center, Vec2::splat(16.0));
        let close_hovered = ui
            .input(|i| i.pointer.hover_pos())
            .map(|p| close_hit.contains(p) && strip.contains(p))
            .unwrap_or(false);

        if close_hovered {
            painter.rect_filled(
                close_hit,
                crate::user::theme::rounding(metrics.row_rounding),
                theme.chrome_active,
            );
            painter.text(
                close_center,
                Align2::CENTER_CENTER,
                super::icon::CLOSE,
                FontId::proportional(12.0),
                theme.text,
            );
        } else if dirty {
            painter.circle_filled(close_center, 4.0, theme.accent);
        } else if response.hovered() {
            painter.text(
                close_center,
                Align2::CENTER_CENTER,
                super::icon::CLOSE,
                FontId::proportional(12.0),
                theme.text_dim,
            );
        }

        if let Some(hover) = tab.content.tooltip(&cx) {
            response.clone().on_hover_text(hover);
        }

        super::context_menu::attach(
            state,
            &response,
            MenuId::Tab,
            Target::Tab(index),
            &mut actions,
        );

        if response.clicked() {
            if close_hovered {
                actions.push(Action::CloseTab(index));
            } else {
                actions.push(Action::SelectTab(index));
            }
        }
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
            let outside = response
                .interact_pointer_pos()
                .is_some_and(|p| !ui.ctx().viewport_rect().contains(p));
            if outside {
                let dropped =
                    crate::keymap::Command::DropTab.to_action_for(state, &Target::Tab(index));
                actions.extend(dropped);
            }
        }

        // Drag to reorder: swap when the pointer crosses a neighbour.
        if response.dragged() {
            if let Some(pos) = response.interact_pointer_pos() {
                if pos.x < rect.left() && index > 0 {
                    actions.push(Action::MoveTab {
                        from: index,
                        to: index - 1,
                    });
                } else if pos.x > rect.right() && index + 1 < count {
                    actions.push(Action::MoveTab {
                        from: index,
                        to: index + 1,
                    });
                }
            }
        }
    }

    // The empty end of the strip is the window's title bar: there is no other
    // one, so dragging blank tab bar drags the window, the way dragging blank
    // title bar does in every program that has a title bar.
    if x < strip.right() {
        let blank = Rect::from_min_max(Pos2::new(x, strip.top()), strip.right_bottom());
        let response = ui.interact(
            blank,
            ui.id().with("tabbar_blank"),
            Sense::click_and_drag(),
        );
        if response.drag_started() {
            actions.push(Action::DragWindow(state.win().id));
        }
        // Double-clicking the empty end of the strip is how every tabbed
        // program asks for one more tab, so it resolves `new_file` rather than
        // reaching for the action the `+` button happens to use.
        if response.double_clicked() {
            actions.extend(crate::keymap::Command::NewFile.to_action(state));
        }
    }

    actions.extend(button(state, ui, new_rect, super::icon::ADD, 15.0, Action::NewFile));
    // The window's close cross. A window with no title bar of its own has to
    // put one somewhere, and the end of the tab strip is where the thing it
    // closes is.
    actions.extend(button(
        state,
        ui,
        close_rect,
        super::icon::CLOSE,
        14.0,
        Action::CloseWindow(state.win().id),
    ));

    actions
}

/// One of the buttons at the end of the strip.
fn button(
    state: &AppState,
    ui: &mut egui::Ui,
    rect: Rect,
    glyph: &str,
    size: f32,
    action: Action,
) -> Option<Action> {
    let response = ui.interact(rect, ui.id().with(("tabbar_button", glyph)), Sense::click());
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, 0.0, state.theme.chrome_active);
    }
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        glyph,
        FontId::proportional(size),
        state.theme.text_dim,
    );
    response.clicked().then_some(action)
}
