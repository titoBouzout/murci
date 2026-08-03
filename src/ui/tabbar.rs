use egui::{Align2, FontId, Pos2, Rect, Sense, Vec2};

use crate::keymap::command::Target;
use crate::state::action::Action;
use crate::state::AppState;
use crate::user::menus::MenuId;

use super::Ctx;

/// Horizontal tab strip with dirty markers, close buttons and drag reordering.
pub fn ui(state: &AppState, ui: &mut egui::Ui) -> Vec<Action> {
    let mut actions = Vec::new();
    let theme = &state.theme;

    egui::ScrollArea::horizontal()
        .id_salt("tabbar")
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 1.0;

                for index in 0..state.win().tabs.len() {
                    let tab = &state.win().tabs[index];
                    let cx = Ctx {
                        state,
                        tab: Some(tab.id),
                        is_active_tab: false,
                    };
                    let title = tab.content.title(&cx);
                    let dirty = tab.content.is_dirty(&cx);
                    let active = state.win().active_tab == Some(index);

                    let font = FontId::proportional(12.5);
                    let text_w = ui.ctx().fonts_mut(|f| {
                        title
                            .chars()
                            .map(|c| f.glyph_width(&font, c))
                            .sum::<f32>()
                    });
                    let width = (text_w + 46.0).clamp(80.0, 260.0);
                    let (rect, response) =
                        ui.allocate_exact_size(Vec2::new(width, 30.0), Sense::click_and_drag());

                    let bg = if active {
                        theme.bg
                    } else if response.hovered() {
                        theme.chrome_active
                    } else {
                        theme.chrome
                    };
                    ui.painter().rect_filled(rect, 0.0, bg);
                    if active {
                        ui.painter().rect_filled(
                            Rect::from_min_size(rect.left_top(), Vec2::new(rect.width(), 2.0)),
                            0.0,
                            theme.accent,
                        );
                    }

                    let label_rect = Rect::from_min_max(
                        rect.left_top() + Vec2::new(10.0, 0.0),
                        rect.right_bottom() - Vec2::new(24.0, 0.0),
                    );
                    ui.painter().with_clip_rect(label_rect).text(
                        label_rect.left_center(),
                        Align2::LEFT_CENTER,
                        &title,
                        font,
                        if active { theme.text } else { theme.text_dim },
                    );

                    // Close affordance: a dot while dirty, an × on hover.
                    let close_center = rect.right_center() - Vec2::new(13.0, 0.0);
                    let close_rect = Rect::from_center_size(close_center, Vec2::splat(16.0));
                    let close_hovered = ui
                        .input(|i| i.pointer.hover_pos())
                        .map(|p| close_rect.contains(p))
                        .unwrap_or(false);

                    if close_hovered {
                        ui.painter()
                            .rect_filled(close_rect, 3.0, theme.chrome_active);
                        ui.painter().text(
                            close_center,
                            Align2::CENTER_CENTER,
                            "✖",
                            FontId::proportional(11.0),
                            theme.text,
                        );
                    } else if dirty {
                        ui.painter().circle_filled(close_center, 4.0, theme.accent);
                    } else if response.hovered() {
                        ui.painter().text(
                            close_center,
                            Align2::CENTER_CENTER,
                            "✖",
                            FontId::proportional(11.0),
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

                    // Drag to reorder: swap when the pointer crosses a neighbour.
                    if response.dragged() {
                        if let Some(pos) = response.interact_pointer_pos() {
                            if pos.x < rect.left() && index > 0 {
                                actions.push(Action::MoveTab {
                                    from: index,
                                    to: index - 1,
                                });
                            } else if pos.x > rect.right() && index + 1 < state.win().tabs.len() {
                                actions.push(Action::MoveTab {
                                    from: index,
                                    to: index + 1,
                                });
                            }
                        }
                    }
                }

                let (rect, response) =
                    ui.allocate_exact_size(Vec2::new(30.0, 30.0), Sense::click());
                if response.hovered() {
                    ui.painter().rect_filled(rect, 0.0, theme.chrome_active);
                }
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    "+",
                    FontId::proportional(16.0),
                    theme.text_dim,
                );
                if response.clicked() {
                    actions.push(Action::NewFile);
                }
                let _ = Pos2::ZERO;
            });
        });

    actions
}
