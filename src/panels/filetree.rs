use egui::{Color32, Sense, Vec2};

use crate::keymap::command::Target;
use crate::state::action::Action;
use crate::ui::Ctx;
use crate::user::menus::MenuId;

use super::{Panel, PanelId};

pub struct FileTreePanel;

impl Panel for FileTreePanel {
    fn id(&self) -> PanelId {
        PanelId::Files
    }
    fn title(&self) -> &'static str {
        "Files"
    }
    fn icon(&self) -> &'static str {
        "🗀"
    }

    fn ui(&self, cx: &Ctx<'_>, ui: &mut egui::Ui) -> Vec<Action> {
        let mut actions = Vec::new();
        let state = cx.state;
        let theme = &state.theme;

        let Some(root) = state.workspace.clone() else {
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
        };

        ui.horizontal(|ui| {
            let name = root
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| root.display().to_string());
            ui.label(
                egui::RichText::new(name.to_uppercase())
                    .size(11.0)
                    .color(theme.text_dim),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("⟳").on_hover_text("Refresh").clicked() {
                    actions.push(Action::RefreshTree);
                }
            });
        });
        ui.add_space(2.0);

        // Only what the user has actually expanded, then virtualized on top of
        // that — so the row count is bounded twice over.
        if let Some(error) = state
            .file_tree
            .listings
            .get(&root)
            .and_then(|l| l.error.as_ref())
        {
            ui.label(egui::RichText::new(error).size(11.0).color(theme.error));
        }

        let rows = state.file_tree.rows();
        let row_h = ui.text_style_height(&egui::TextStyle::Body) + 4.0;

        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show_rows(ui, row_h, rows.len(), |ui, range| {
                for index in range {
                    let row = &rows[index];
                    let indent = 4.0 + row.depth as f32 * 12.0;

                    let (rect, response) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width().max(120.0), row_h),
                        Sense::click(),
                    );
                    let selected = state.file_tree.selected.as_deref() == Some(&row.entry.path);
                    if selected {
                        ui.painter().rect_filled(rect, 3.0, theme.chrome_active);
                    } else if response.hovered() {
                        ui.painter()
                            .rect_filled(rect, 3.0, theme.chrome_active.gamma_multiply(0.6));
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
                            ui.painter().circle_stroke(
                                c,
                                3.5,
                                egui::Stroke::new(1.2, theme.text_dim),
                            );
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
                    ui.painter().text(
                        rect.left_center() + Vec2::new(indent + 14.0, 0.0),
                        egui::Align2::LEFT_CENTER,
                        &row.entry.name,
                        egui::FontId::proportional(13.0),
                        color,
                    );

                    // Right-clicking a row acts on that row, whether or not it
                    // is the selected one.
                    crate::ui::context_menu::attach(
                        state,
                        &response,
                        MenuId::Tree,
                        Target::Path(row.entry.path.clone()),
                        &mut actions,
                    );

                    // A click selects — opening a file is a double click, so
                    // walking the tree with the mouse does not litter the tab
                    // bar with files you were only looking at.
                    if response.clicked() {
                        actions.push(Action::SelectPath(row.entry.path.clone()));
                        if row.entry.is_dir {
                            actions.push(Action::ToggleDir(row.entry.path.clone()));
                        }
                    }
                    if response.double_clicked() && !row.entry.is_dir {
                        actions.push(Action::OpenPath(row.entry.path.clone()));
                    }
                }
            });

        actions
    }
}
