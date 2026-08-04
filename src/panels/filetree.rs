use egui::{Color32, Sense, Vec2};

use crate::keymap::command::Target;
use crate::state::action::Action;
use crate::state::filetree::SelectMode;
use crate::ui::Ctx;
use crate::user::menus::MenuId;

use super::{Panel, PanelId};

/// Where the name starts, measured from the row's indent: the disclosure arrow
/// lives to the left of it. Clicking before this expands, clicking after it
/// selects, so walking the tree never disturbs the selection and picking a
/// folder never folds it away.
const NAME_OFFSET: f32 = 14.0;

/// How much of the name's line a symlink's mark takes before it.
const LINK_WIDTH: f32 = 12.0;

/// The mark on a row that is a symlink: two little chain rings, painted rather
/// than typed for the same reason the disclosure arrows are — a chain glyph is
/// exactly the character a bitmap font tends not to carry.
fn paint_link(painter: &egui::Painter, left: egui::Pos2, color: Color32) {
    let stroke = egui::Stroke::new(1.1, color);
    let c = left + Vec2::new(3.4, 0.0);
    painter.circle_stroke(c, 2.5, stroke);
    painter.circle_stroke(c + Vec2::new(3.4, 0.0), 2.5, stroke);
}

pub struct FileTreePanel;

impl Panel for FileTreePanel {
    fn id(&self) -> PanelId {
        PanelId::Files
    }
    fn title(&self) -> &'static str {
        "Files"
    }
    fn icon(&self) -> &'static str {
        crate::ui::icon::FOLDER
    }

    /// The narrowest the sidebar can be with every open row's name whole.
    /// Proportional to what the user has expanded — which is what it has to
    /// measure, and it only runs when they ask for it by double-clicking the
    /// edge, never per frame.
    fn preferred_width(&self, cx: &Ctx<'_>, ctx: &egui::Context) -> Option<f32> {
        let rows = cx.state.tree().rows(&cx.state.tree_cache);
        if rows.is_empty() {
            return None;
        }
        let metrics = &cx.state.theme.metrics;
        let font = egui::FontId::proportional(13.0);
        let widest = ctx.fonts_mut(|fonts| {
            rows.iter()
                .map(|row| {
                    let name = fonts
                        .layout_no_wrap(row.entry.name.clone(), font.clone(), Color32::WHITE)
                        .size()
                        .x;
                    let link = if row.entry.is_link { LINK_WIDTH } else { 0.0 };
                    metrics.row_padding.left
                        + row.depth as f32 * metrics.row_indent
                        + NAME_OFFSET
                        + metrics.row_icon_gap
                        + link
                        + name
                })
                .fold(0.0f32, f32::max)
        });
        // Room for the panel's own margins and the scrollbar beside the names.
        Some(widest + metrics.sidebar_padding.horizontal() + metrics.row_padding.horizontal() + 16.0)
    }

    fn ui(&self, cx: &Ctx<'_>, ui: &mut egui::Ui) -> Vec<Action> {
        let mut actions = Vec::new();
        let state = cx.state;
        let theme = &state.theme;

        // Empty because no folder was opened, or because the user closed every
        // root: either way there is nothing to show but the way back.
        if state.tree().roots.is_empty() {
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new("No folder open")
                    .color(theme.text_dim)
                    .size(12.0),
            );
            ui.add_space(6.0);
            if ui.button("Open Folder…").clicked() {
                actions.push(Action::OpenFolderDialog);
            }
            return actions;
        }

        // No title and no buttons: the workspace is a row in the tree like any
        // other folder, and refreshing it is a command like anything else. The
        // tree watches the directories it is showing, so the button was for a
        // case the watches already cover.

        // Only what the user has actually expanded, then virtualized on top of
        // that — so the row count is bounded twice over.
        // A root that cannot be listed says so — the rest of the tree is still
        // fine, and one line per root is bounded by the rows above it.
        for root in &state.tree().roots {
            if let Some(error) = state
                .tree_cache
                .listings
                .get(root)
                .and_then(|l| l.error.as_ref())
            {
                ui.label(egui::RichText::new(error).size(11.0).color(theme.error));
            }
        }

        let metrics = &theme.metrics;
        let rows = state.tree().rows(&state.tree_cache);
        // The theme names a row height; the text still has to fit in it, so it
        // is a floor rather than the answer.
        let row_h = metrics
            .row_height
            .max(ui.text_style_height(&egui::TextStyle::Body) + metrics.row_padding.vertical());

        // A locate asks for a row that may not have existed yet when it was
        // asked for. Fill the request the frame the row turns up, and say so,
        // so it is not re-scrolled on every frame after.
        let mut area = egui::ScrollArea::both().auto_shrink([false, false]);
        if let Some(wanted) = &state.tree().reveal {
            match rows.iter().position(|row| &row.entry.path == wanted) {
                Some(index) => {
                    let middle = (ui.available_height() - row_h) * 0.5;
                    area = area.vertical_scroll_offset((index as f32 * row_h - middle).max(0.0));
                    actions.push(Action::TreeRevealed);
                }
                // Nothing left to list and still no row: the path is not in the
                // tree at all, so stop looking rather than scan for it forever.
                None if state.tree_cache.loading.is_empty() => {
                    actions.push(Action::TreeRevealed);
                }
                None => {}
            }
        }

        let modifiers = ui.input(|i| i.modifiers);

        area.show_rows(ui, row_h, rows.len(), |ui, range| {
            for index in range {
                let row = &rows[index];
                let indent = metrics.row_padding.left + row.depth as f32 * metrics.row_indent;

                let (rect, response) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width().max(120.0), row_h),
                    Sense::click(),
                );
                let selected = state.tree().is_selected(&row.entry.path);
                let rounding = crate::user::theme::rounding(metrics.row_rounding);
                if selected {
                    ui.painter().rect_filled(rect, rounding, theme.chrome_active);
                } else if response.hovered() {
                    ui.painter()
                        .rect_filled(rect, rounding, theme.chrome_active.gamma_multiply(0.6));
                }

                // Painted rather than glyphs: disclosure arrows are exactly
                // the characters bitmap fonts tend not to carry.
                let color: Color32 = if row.entry.is_dir {
                    theme.text
                } else {
                    theme.text_dim
                };
                if row.entry.is_dir {
                    let c = rect.left_center() + Vec2::new(indent + 4.0, 0.0);
                    if row.loading {
                        ui.painter()
                            .circle_stroke(c, 3.5, egui::Stroke::new(1.2, theme.text_dim));
                    } else {
                        let (a, b, t) = if row.expanded {
                            (
                                c + Vec2::new(-4.0, -2.0),
                                c + Vec2::new(4.0, -2.0),
                                c + Vec2::new(0.0, 3.5),
                            )
                        } else {
                            (
                                c + Vec2::new(-2.0, -4.0),
                                c + Vec2::new(-2.0, 4.0),
                                c + Vec2::new(3.5, 0.0),
                            )
                        };
                        ui.painter().add(egui::Shape::convex_polygon(
                            vec![a, b, t],
                            theme.text_dim,
                            egui::Stroke::NONE,
                        ));
                    }
                }
                // A link is marked where the name begins, and pushes the name
                // along: the mark belongs to the row, not on top of its text.
                let mut name_at =
                    rect.left_center() + Vec2::new(indent + NAME_OFFSET + metrics.row_icon_gap, 0.0);
                if row.entry.is_link {
                    paint_link(ui.painter(), name_at, theme.text_dim);
                    name_at.x += LINK_WIDTH;
                }
                ui.painter().text(
                    name_at,
                    egui::Align2::LEFT_CENTER,
                    &row.entry.name,
                    egui::FontId::proportional(13.0),
                    color,
                );

                // Right-clicking inside the selection acts on the whole of it;
                // right-clicking outside it selects that row first, so the menu
                // never acts on something the user cannot see is chosen.
                if response.secondary_clicked() && !selected {
                    actions.push(Action::SelectPath {
                        path: row.entry.path.clone(),
                        mode: SelectMode::Replace,
                    });
                }
                let targets = if selected {
                    state.tree().targets()
                } else {
                    vec![row.entry.path.clone()]
                };
                crate::ui::context_menu::attach(
                    state,
                    &response,
                    MenuId::Tree,
                    Target::Paths(targets),
                    &mut actions,
                );

                // The arrow column expands, the name selects — with the same
                // three gestures a file manager has. Opening a file is still a
                // double click, so walking the tree with the mouse does not
                // litter the tab bar with files you were only looking at.
                if response.clicked() {
                    let on_arrow = response
                        .interact_pointer_pos()
                        .is_some_and(|pos| pos.x < rect.left() + indent + NAME_OFFSET);
                    if row.entry.is_dir && on_arrow {
                        actions.push(Action::ToggleDir(row.entry.path.clone()));
                    } else {
                        actions.push(Action::SelectPath {
                            path: row.entry.path.clone(),
                            mode: if modifiers.command {
                                SelectMode::Toggle
                            } else if modifiers.shift {
                                SelectMode::Range
                            } else {
                                SelectMode::Replace
                            },
                        });
                    }
                }
                if response.double_clicked() {
                    actions.push(if row.entry.is_dir {
                        Action::ToggleDir(row.entry.path.clone())
                    } else {
                        Action::OpenPath(row.entry.path.clone())
                    });
                }
            }
        });

        actions
    }
}
