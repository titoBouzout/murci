use egui::{Color32, Sense, Vec2};

use crate::keymap::command::Target;
use crate::state::action::Action;
use crate::state::filetree::SelectMode;
use crate::ui::Ctx;
use crate::user::menus::MenuId;

use super::{Panel, PanelId};

/// Where the name starts, measured from the row's indent: the icon lives to
/// the left of it. Clicking before this expands, clicking after it selects, so
/// walking the tree never disturbs the selection and picking a folder never
/// folds it away.
///
/// Proportional to the glyph, because that is what is in the column: the
/// theme's `icon_size` is the em the icon is drawn at, and a Material icon
/// fills its em.
fn name_offset(metrics: &crate::user::theme::Metrics) -> f32 {
    metrics.icon_size
}

/// What a row is drawn with. A folder says whether it is open, and a symlink
/// says so on the icon itself rather than by pinning a second mark beside the
/// name — one column, one glyph, whatever the row is.
///
/// A symlinked folder shows the linked-folder glyph in both states: Material
/// has no open form of it, and whether a folder is open is already on screen
/// underneath it, in the rows that are or are not indented below.
fn glyph(entry: &crate::state::filetree::FsEntry, expanded: bool) -> &'static str {
    use crate::ui::icon;
    match (entry.is_dir, entry.is_link, expanded) {
        (true, true, _) => icon::FOLDER_LINK,
        (true, false, true) => icon::FOLDER_OPEN,
        (true, false, false) => icon::FOLDER,
        (false, true, _) => icon::LINK,
        (false, false, _) => icon::FILE,
    }
}

pub struct FileTreePanel;

impl Panel for FileTreePanel {
    fn id(&self) -> PanelId {
        PanelId::Files
    }
    fn title(&self) -> &'static str {
        "Files"
    }
    /// The folder standing *open*, not the closed one: this button is the panel
    /// that shows what is inside the folders, and Material's open form says
    /// that where the shut one only says "a folder".
    fn icon(&self) -> &'static str {
        crate::ui::icon::FOLDER_OPEN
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
        let metrics = &cx.state.theme().metrics;
        let font = egui::FontId::proportional(13.0);
        let widest = ctx.fonts_mut(|fonts| {
            rows.iter()
                .map(|row| {
                    let name = fonts
                        .layout_no_wrap(row.entry.name.clone(), font.clone(), Color32::WHITE)
                        .size()
                        .x;
                    metrics.row_padding.left
                        + row.depth as f32 * metrics.row_indent
                        + name_offset(metrics)
                        + metrics.row_icon_gap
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
        let theme = state.theme();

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

        // Which root each row belongs to, so a pointer anywhere in a root's
        // block — its own row or one of its children — names that root. One
        // pass over the rows already flattened, which is bounded by what is
        // expanded.
        let root_of: Vec<usize> = {
            let mut out = Vec::with_capacity(rows.len());
            let mut current = 0usize;
            for (index, row) in rows.iter().enumerate() {
                if row.depth == 0 && index > 0 {
                    current += 1;
                }
                out.push(current);
            }
            out
        };
        // Where the roots are being dragged from and to, filled in as the rows
        // are drawn and acted on once they have all been seen.
        let mut dragged_root: Option<(usize, std::path::PathBuf)> = None;
        let mut over_root: Option<usize> = None;
        let pointer = ui.ctx().pointer_interact_pos();

        area.show_rows(ui, row_h, rows.len(), |ui, range| {
            for index in range {
                let row = &rows[index];
                let indent = metrics.row_padding.left + row.depth as f32 * metrics.row_indent;

                // A root can be dragged up and down the list; everything else
                // is a click. Dragging a file is not a gesture this tree has,
                // and a row that senses drags is a row that stops sensing
                // clicks the moment the pointer twitches.
                let sense = if row.depth == 0 {
                    Sense::click_and_drag()
                } else {
                    Sense::click()
                };
                let (slot, response) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width().max(120.0), row_h),
                    sense,
                );
                // Rows slide to where they now belong rather than appearing
                // there: the animated value is the row's *place in the list*,
                // not its y, so scrolling moves nothing and a reorder moves
                // everything that changed place. One eased value per visible
                // row — never per row that exists.
                let shown = ui.ctx().animate_value_with_time(
                    ui.id().with(("tree-slot", &row.entry.path)),
                    index as f32,
                    0.12,
                );
                let rect = slot.translate(Vec2::new(0.0, (shown - index as f32) * row_h));
                if row.depth == 0 && response.dragged() {
                    dragged_root = Some((root_of[index], row.entry.path.clone()));
                }
                if pointer.is_some_and(|p| slot.y_range().contains(p.y)) {
                    over_root = Some(root_of[index]);
                }
                let selected = state.tree().is_selected(&row.entry.path);
                let rounding = crate::user::theme::rounding(metrics.row_rounding);
                if selected {
                    ui.painter().rect_filled(rect, rounding, theme.chrome_active);
                } else if response.hovered() {
                    ui.painter()
                        .rect_filled(rect, rounding, theme.chrome_active.gamma_multiply(0.6));
                }

                // The icon column. A folder's icon *is* its disclosure control
                // — open or shut is the picture, not an arrow beside it — so
                // there is one glyph per row and it comes from the same font
                // as every other icon in the chrome.
                let color: Color32 = if row.entry.is_dir {
                    theme.text
                } else {
                    theme.text_dim
                };
                let offset = name_offset(metrics);
                let icon_at = rect.left_center() + Vec2::new(indent + offset * 0.5, 0.0);
                if row.loading {
                    ui.painter()
                        .circle_stroke(icon_at, 3.5, egui::Stroke::new(1.2, theme.text_dim));
                } else {
                    ui.painter().text(
                        icon_at,
                        egui::Align2::CENTER_CENTER,
                        glyph(&row.entry, row.expanded),
                        egui::FontId::proportional(metrics.icon_size),
                        theme.text_dim,
                    );
                }
                let name_at =
                    rect.left_center() + Vec2::new(indent + offset + metrics.row_icon_gap, 0.0);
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

                // The icon column expands, the name selects — with the same
                // three gestures a file manager has. Opening a file is still a
                // double click, so walking the tree with the mouse does not
                // litter the tab bar with files you were only looking at.
                if response.clicked() {
                    let on_icon = response
                        .interact_pointer_pos()
                        .is_some_and(|pos| pos.x < rect.left() + indent + offset);
                    if row.entry.is_dir && on_icon {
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

        // A root dragged over another one changes places with it, as it
        // crosses rather than when it is let go: the list under the pointer is
        // the answer, and the rows ease into their new places.
        if let (Some((from, path)), Some(to)) = (dragged_root, over_root) {
            if from != to {
                actions.push(Action::MoveRoot { path, to });
            }
        }

        actions
    }
}
