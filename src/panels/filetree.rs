use egui::{Color32, Sense, Vec2};

use crate::keymap::command::Target;
use crate::state::action::Action;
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
                    .size(cx.state.ui_font_size()),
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
                ui.label(egui::RichText::new(error).size(cx.state.ui_font_size()).color(theme.error));
            }
        }

        let metrics = &theme.metrics;
        let rows = state.tree().rows(&state.tree_cache);
        // The theme names a row height; the text still has to fit in it, so it
        // is a floor rather than the answer.
        let row_h = metrics
            .row_height
            .max(ui.text_style_height(&egui::TextStyle::Body) + metrics.row_padding.vertical());
        // What one row costs from the top of one to the top of the next: the
        // row plus the gap the layout puts under it. `show_rows` virtualises on
        // exactly this, so anything that turns a row number into a y — the
        // reveal, the drop line, the row a pointer is over — has to use it too,
        // or it drifts one gap further down the list with every row.
        let pitch = row_h + ui.spacing().item_spacing.y;

        // Vertical only. Every row is allocated exactly the width that is
        // there and the name is *painted* into it, so there is never anything
        // to the right to scroll to; a horizontal bar could only ever appear
        // from a rounding crumb, which is what used to flash up along the
        // bottom of the tree the moment the pointer interacted with it. A name
        // too long for the sidebar is read by widening the sidebar — that is
        // what double-clicking its edge is for.
        let mut area = egui::ScrollArea::vertical().auto_shrink([false, false]);

        // egui fades both ends of a scroll area to say there is more that way.
        // At the bottom that is exactly what it is for; at the top it says the
        // thing the pinned parents already say, and it says it *while they
        // arrive*: the fade darkens over the first `fade.size` points of
        // scroll, which is about the distance a folder travels to reach its
        // pinned place, and then the pinned row is painted over it and the
        // shadow it had just built disappears — a flicker at the top of every
        // scroll. egui has one strength for both ends, so the fade is turned
        // off here and the bottom half of it painted below, from the same
        // numbers.
        let fade = ui.spacing().scroll.fade;
        ui.spacing_mut().scroll.fade.strength = 0.0;

        // A locate asks for a row that may not have existed yet when it was
        // asked for. Fill the request the frame the row turns up, and say so,
        // so it is not re-scrolled on every frame after.
        if let Some(wanted) = &state.tree().reveal {
            match rows.iter().position(|row| &row.entry.path == wanted) {
                Some(index) => {
                    let middle = (ui.available_height() - row_h) * 0.5;
                    area = area.vertical_scroll_offset((index as f32 * pitch - middle).max(0.0));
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

        // The keyboard asks for less: bring the row it moved to into view, and
        // no further. A locate centres because the user has lost the file and
        // the middle of the list is where the eye goes; arrowing down a long
        // list must not jump the list a row at a time under the hand, so this
        // moves only when the cursor has reached an edge.
        //
        // The offset it measures against is the one this list ended last frame,
        // kept in egui's scratch memory: a scroll area can only be *given* an
        // offset before it is built, and the one it is at is a thing it says
        // afterwards.
        let offset_id = ui.id().with("tree-offset");
        if let Some(wanted) = &state.tree().follow {
            match rows.iter().position(|row| &row.entry.path == wanted) {
                Some(index) => {
                    let at: f32 = ui.ctx().data(|d| d.get_temp(offset_id)).unwrap_or(0.0);
                    let top = index as f32 * pitch;
                    let bottom = top + row_h;
                    // The top of the list is not the top of what can be seen:
                    // the pinned folders stand there, one per level above this
                    // row, and a row scrolled to the very top lands *behind*
                    // them. So the edge this measures against is under the
                    // stack — as many rows down as the row is deep — which is
                    // exactly the depth of the chain that would be pinned when
                    // it gets there. Never more than the list is tall, or a
                    // deep row would push itself off the bottom to clear a
                    // stack that cannot fit anyway.
                    let seen = ui.available_height();
                    let under = match state.settings().tree_sticky_parents {
                        true => (rows[index].depth as f32 * pitch).min((seen - row_h).max(0.0)),
                        false => 0.0,
                    };
                    // Above that edge: scroll up to it. Below the bottom:
                    // scroll down to it. Between them: leave the list alone.
                    let want = at.min(top - under).max(bottom - seen).max(0.0);
                    area = area.vertical_scroll_offset(want);
                    actions.push(Action::TreeFollowed);
                }
                // The row is not there — a folder still listing, or a path the
                // tree does not show. Stop looking rather than scan every frame.
                None if state.tree_cache.loading.is_empty() => {
                    actions.push(Action::TreeFollowed);
                }
                None => {}
            }
        }

        // And says which row it landed on, by tinting it — the hover colour, so
        // it reads as "here it is" and never as picked, and the selection the
        // user had is still theirs. It holds while the eye travels there and
        // then fades out, and the tree forgets the row as the tint goes.
        //
        // The clock starts when the row is on screen, not when the locate was
        // asked for: the ancestors may still be listing, and a tint that spent
        // its life on a row that did not exist yet would say nothing. Timed
        // from the frame rather than from an instant in `AppState`, because
        // nothing in the state ticks — a window that is not drawing is not
        // fading anything.
        let located = state.tree().located.clone();
        let mut lit = 0.0f32;
        if let Some(path) = &located {
            // Long enough to find with the eye, short enough not to be taken
            // for a mode the tree is now in.
            const HOLD: f64 = 1.0;
            const FADE: f64 = 0.5;
            let fade = if state.settings().tree_animation { FADE } else { 0.0 };
            let now = ui.input(|i| i.time);
            let since_id = ui.id().with("locate-since");
            let since = match ui.ctx().data(|d| d.get_temp::<(std::path::PathBuf, f64)>(since_id)) {
                Some((was, at)) if &was == path => Some(at),
                // Not started yet, or started on the row of an older locate.
                _ => rows.iter().any(|row| &row.entry.path == path).then(|| {
                    ui.ctx()
                        .data_mut(|d| d.insert_temp(since_id, (path.clone(), now)));
                    now
                }),
            };
            let gone = match since {
                Some(since) if fade > 0.0 => ((now - since - HOLD) / fade).clamp(0.0, 1.0),
                Some(since) => f64::from(now - since >= HOLD),
                // Still waiting for the row: full tint, and no clock running.
                None => 0.0,
            };
            lit = 1.0 - gone as f32;
            if lit <= 0.0 {
                actions.push(Action::TreeLocateFaded);
            } else if since.is_some() {
                // Nothing else on screen is moving while it fades, so the
                // frames it needs have to be asked for.
                ui.ctx().request_repaint();
            }
        }
        // How lit a row is short of being picked: the pointer on it, or a
        // locate fading off it.
        let lit_row = |row: &crate::state::filetree::Row<'_>, hovered: bool| match hovered {
            true => 1.0,
            false => match located.as_deref() == Some(row.entry.path.as_path()) {
                true => lit,
                false => 0.0,
            },
        };
        // Nothing is drawn for the keyboard's own row. It is the row that is
        // picked in every case but one — a plain arrow key selects what it
        // lands on, and only the far end of a shift-run is a cursor that is not
        // also the selection — so a second mark on top of the fill would be a
        // ring around almost every selected row, saying what the fill already
        // says.

        let modifiers = ui.input(|i| i.modifiers);

        // The root being dragged, if one is: kept in egui's own scratch memory
        // rather than in `AppState`, because it is a gesture in progress and
        // not something the editor knows. It lives exactly as long as the
        // pointer is down.
        let drag_id = ui.id().with("root-drag");
        let scroll_id = ui.id().with("root-drag-scroll");
        let mut drag: Option<RootDrag> = ui.ctx().data(|d| d.get_temp(drag_id));
        // And what any row's drag is carrying, for as long as it lasts. Kept
        // beside the root drag rather than folded into it because the two are
        // different gestures on one press: a root dragged up the list reorders
        // it, and *anything* dragged out of the window goes to another window.
        // Which of them it is is not known until the pointer says so, so both
        // are alive at once and each answers for the half of the screen it is
        // about.
        let carry_id = ui.id().with("tree-carry");
        let mut carry: Option<Carry> = ui.ctx().data(|d| d.get_temp(carry_id));
        // Dragging against an edge scrolls the list, and the scroll it asked
        // for last frame is what this frame's area starts at — the offset can
        // only be *given* to a scroll area before it is built.
        if drag.is_some() {
            if let Some(offset) = ui.ctx().data(|d| d.get_temp::<f32>(scroll_id)) {
                area = area.vertical_scroll_offset(offset);
            }
        }
        // Where a drag begins, filled in by the row it begins on.
        let mut started: Option<RootDrag> = None;
        let mut took: Option<Carry> = None;
        let pointer = ui.ctx().pointer_interact_pos();
        // Has the gesture left the window? That is the whole question that
        // separates the two drags: inside, a root is being reordered and
        // anything else is being held; outside, whatever it is has left for
        // another window.
        let outside = pointer.is_some_and(|at| !ui.ctx().viewport_rect().contains(at));

        // Where a row in the list actually lands, taken from the first one
        // drawn rather than worked out again. A scroll area rounds the origin
        // it gives its content to whole pixels, and the rect it reports back
        // is not rounded — so a pinned row placed from the reported rect sits
        // up to a pixel to the side of the row it is standing in for, and the
        // folder slides sideways at the moment it sticks.
        let mut lane: Option<egui::Rangef> = None;
        let out = area.show_rows(ui, row_h, rows.len(), |ui, range| {
            for index in range {
                let row = &rows[index];

                // Every row can be dragged. A root dragged up and down the list
                // reorders it; any row dragged out of the window goes to
                // another window, which is what a file tree is for — the folder
                // you can see is the folder you want over there.
                let (slot, response) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width().max(120.0), row_h),
                    Sense::click_and_drag(),
                );
                lane = Some(slot.x_range());
                // Rows slide to where they now belong rather than appearing
                // there: the animated value is the row's *place in the list*,
                // not its y, so scrolling moves nothing and a reorder moves
                // everything that changed place. One eased value per visible
                // row — never per row that exists.
                // Off unless asked for: a folder opening is an answer to a
                // click, and the rows below it travelling to their new places
                // is the most motion the interface makes for the least said.
                // Zero time still goes through egui, so the value is simply
                // there this frame and no memory is kept per row.
                //
                // Keyed by the root it was reached through as well as by its
                // path: a folder promoted out of a root that is still on
                // screen is in the list twice, and two rows on one animated
                // value pull it between their two places every frame — the
                // row lands under the wrong one, so the highlight follows the
                // pointer onto a row it is not over and the indentation of
                // everything under it reads as jumping about.
                let shown = ui.ctx().animate_value_with_time(
                    ui.id().with(("tree-slot", row.root, &row.entry.path)),
                    index as f32,
                    if state.settings().tree_animation { 0.12 } else { 0.0 },
                );
                let rect = slot.translate(Vec2::new(0.0, (shown - index as f32) * pitch));
                // The row the pointer is on, as a row: which root it hangs
                // under decides whether *this* copy of the folder is picked.
                let root = state.tree().roots.get(row.root).cloned();
                let selected = root
                    .as_deref()
                    .is_some_and(|root| state.tree().is_selected(root, &row.entry.path));
                // A drag takes hold of the row where the pointer landed on it,
                // and remembers where on the row that was: the row rides under
                // the pointer for as long as the gesture lasts instead of
                // snapping its middle to it.
                if response.drag_started() {
                    took = Some(Carry { paths: carried_paths(state, row, selected) });
                    if row.depth == 0
                        && let Some(at) = response.interact_pointer_pos()
                    {
                        started = Some(RootDrag {
                            path: row.entry.path.clone(),
                            grab: at.y - rect.top(),
                        });
                    }
                }
                paint_row(
                    ui.painter(),
                    rect,
                    row,
                    selected,
                    lit_row(row, response.hovered()),
                    metrics,
                    theme,
                );
                row_input(
                    state,
                    &response,
                    rect,
                    row,
                    root,
                    selected,
                    modifiers,
                    metrics,
                    &mut actions,
                );
            }
        });

        // Where the list ended up, for the next frame's follow to measure
        // against. One float per sidebar, written where every other gesture in
        // progress is kept.
        ui.ctx()
            .data_mut(|d| d.insert_temp(offset_id, out.state.offset.y));

        if let Some(begun) = started {
            drag = Some(begun);
        }
        if let Some(begun) = took {
            carry = Some(begun);
        }

        // The folders the row at the top is inside, pinned where they
        // belong: scrolled deep into a project, the sidebar still says where
        // what you are looking at lives. Painted after the list and in the
        // same layer, so the pinned rows are over the ones sliding under them,
        // and interacted with after them too, so a click on one is a click on
        // the folder and not on whatever it is covering.
        //
        // A folder's pinned place is its *depth*: the root sits at the top of
        // the list, its open child a row below it, and so on down to the row
        // the top edge is cutting through. So a folder is pinned from the
        // moment its own place in the list reaches that spot — not once it has
        // scrolled away and come back — and an unscrolled tree is pinned
        // exactly where it already is, pixel for pixel. Scrolling from there
        // moves nothing at the top: the list slides underneath and the folders
        // stay.
        //
        // Costs one row per level of depth. The chain above the top row is
        // found by walking up from it for a shallower depth, and the rest by
        // walking down from it for as long as each row keeps pace with its own
        // depth — which it does for at most as many rows as the chain is deep.
        // Neither walk is bounded by the size of the tree.
        if state.settings().tree_sticky_parents && !rows.is_empty() {
            let visible = out.inner_rect;
            // Where a row sits in the list, and where a folder of that depth
            // is pinned. A folder is at home when the first has reached the
            // second.
            let top_of = |index: usize| visible.top() - out.state.offset.y + index as f32 * pitch;
            let slot = |depth: usize| visible.top() + depth as f32 * pitch;

            // The row the top edge cuts through. Everything above it is off
            // screen, so its ancestors are the folders that have gone.
            let first = ((out.state.offset.y / pitch).floor().max(0.0) as usize)
                .min(rows.len().saturating_sub(1));
            // Which folder holds each place, one per level: `chain[d]` is the
            // row pinned at depth `d`.
            let mut chain: Vec<usize> = Vec::new();
            let mut want = rows[first].depth;
            let mut index = first;
            while want > 0 && index > 0 {
                index -= 1;
                if rows[index].depth < want {
                    want = rows[index].depth;
                    chain.push(index);
                }
            }
            chain.reverse();

            // Then down from there, taking in the folders whose own place has
            // reached the one they are pinned at. A row shallower than the
            // chain is the end of a list, and turns everything from its level
            // down out of the stack — pushed up by exactly where that row is,
            // so the folder leaves at the speed the list is moving and the one
            // arriving takes its place at the moment it gets there.
            let mut leaving: Vec<(usize, f32)> = Vec::new();
            // The row that has *not* got there yet, which is what pushes the
            // stack the rest of the way out.
            let mut coming = None;
            let mut index = first;
            while index < rows.len() {
                let row = &rows[index];
                if top_of(index) > slot(row.depth) {
                    coming = Some(index);
                    break;
                }
                if row.depth < chain.len() {
                    let deepest = chain.len() - 1;
                    let base = top_of(index);
                    for (step, member) in chain.drain(row.depth..).enumerate() {
                        let depth = row.depth + step;
                        let out = base - (deepest - depth + 1) as f32 * pitch;
                        leaving.push((member, out.min(slot(depth))));
                    }
                }
                // Only a folder with a list under it: a shut one, or one whose
                // listing has not arrived, says nothing about where the rows
                // below it are, because none of them are inside it.
                if row.depth == chain.len()
                    && row.expanded
                    && rows.get(index + 1).is_some_and(|next| next.depth > row.depth)
                {
                    chain.push(index);
                }
                index += 1;
            }

            // Where each folder still in the stack is drawn: its own place,
            // unless the row on its way in has begun to push it out. Only the
            // levels that row is taking over move — a folder's ancestors are
            // not displaced by something arriving inside them.
            let deepest = chain.len().saturating_sub(1);
            let coming = coming
                .filter(|&index| rows[index].depth <= deepest)
                .map(|index| (rows[index].depth, top_of(index)));
            let stack: Vec<(usize, f32)> = chain
                .iter()
                .enumerate()
                .map(|(depth, &member)| {
                    let mut y = slot(depth);
                    if let Some((from, base)) = coming
                        && depth >= from
                    {
                        y = y.min(base - (deepest - depth + 1) as f32 * pitch);
                    }
                    (member, y)
                })
                .collect();

            if !stack.is_empty() {
                let painter = ui.painter().with_clip_rect(visible);
                // Deepest first, so a folder on its way out slides up *behind*
                // the one that holds it rather than across it. Each row brings
                // its own background for the same reason, and because the rows
                // going by underneath would otherwise read through it.
                // Exactly where the row is in the list, so it is standing
                // still when it sticks. There is always a row drawn when there
                // is a stack, so the fallback is for a list that has none.
                let lane = lane.unwrap_or(visible.x_range());
                let draw = |index: usize, y: f32| {
                    let row = &rows[index];
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(lane.min, y),
                        Vec2::new(lane.span(), row_h),
                    );
                    painter.rect_filled(
                        egui::Rect::from_min_size(
                            rect.left_top(),
                            Vec2::new(lane.span(), pitch),
                        ),
                        0.0,
                        theme.sidebar,
                    );
                    (row, rect)
                };
                for &(index, y) in leaving.iter().rev() {
                    let (row, rect) = draw(index, y);
                    let root = state.tree().roots.get(row.root).cloned();
                    let selected = root
                        .as_deref()
                        .is_some_and(|root| state.tree().is_selected(root, &row.entry.path));
                    // No interaction: it is a row in the act of going, and half
                    // of it is behind the folder above it.
                    paint_row(
                        &painter,
                        rect,
                        row,
                        selected,
                        lit_row(row, false),
                        metrics,
                        theme,
                    );
                }
                for &(index, y) in stack.iter().rev() {
                    let (row, rect) = draw(index, y);
                    let root = state.tree().roots.get(row.root).cloned();
                    let selected = root
                        .as_deref()
                        .is_some_and(|root| state.tree().is_selected(root, &row.entry.path));
                    // A pinned row answers the pointer the way it did in the
                    // list, drags included: it is over the row it came from,
                    // so anything it does not take is a gesture the tree has
                    // lost. Collapsing the folder you are inside from the top
                    // of the list is half of what being able to see it is for,
                    // and at rest a root is pinned exactly where its own row
                    // is — sensing clicks only there would be a root that
                    // cannot be dragged until it has been scrolled.
                    let response = ui.interact(
                        rect,
                        ui.id().with(("tree-sticky", row.root, &row.entry.path)),
                        Sense::click_and_drag(),
                    );
                    if response.drag_started() {
                        carry = Some(Carry { paths: carried_paths(state, row, selected) });
                        if row.depth == 0
                            && let Some(at) = response.interact_pointer_pos()
                        {
                            drag = Some(RootDrag {
                                path: row.entry.path.clone(),
                                grab: at.y - rect.top(),
                            });
                        }
                    }
                    paint_row(
                        &painter,
                        rect,
                        row,
                        selected,
                        lit_row(row, response.hovered()),
                        metrics,
                        theme,
                    );
                    row_input(
                        state,
                        &response,
                        rect,
                        row,
                        root,
                        selected,
                        modifiers,
                        metrics,
                        &mut actions,
                    );
                }
                // The line under the stack, saying the rows above it are not
                // where they belong in the list. Only once the stack is holding
                // a folder somewhere other than where the list would have put
                // it — at rest it is the list, and a rule across it would be a
                // rule across nothing.
                let (_, last) = stack[stack.len() - 1];
                let resting = leaving.is_empty()
                    && (last + pitch - top_of(chain[deepest] + 1)).abs() < 0.5;
                if !resting {
                    painter.hline(
                        visible.x_range(),
                        last + pitch,
                        egui::Stroke::new(metrics.border, theme.border),
                    );
                }
            }
        }

        // The bottom fade, egui's own, painted over the rows and the stack:
        // strongest while there is a fade's worth of list still below, and
        // gone as the last row arrives. Two triangles, whatever the list is
        // long.
        let below = out.content_size.y - out.state.offset.y - out.inner_rect.height();
        if fade.strength > 0.0 && fade.size > 0.0 && below > 0.0 {
            let t = (below / fade.size).clamp(0.0, 1.0) * fade.strength;
            let rect = egui::Rect::from_min_max(
                egui::pos2(out.inner_rect.left(), out.inner_rect.bottom() - fade.size),
                out.inner_rect.right_bottom(),
            );
            ui.painter().add(egui::Shape::gradient_rect(
                rect,
                egui::Direction::BottomUp,
                [theme.sidebar.gamma_multiply(t), egui::Color32::TRANSPARENT],
            ));
        }

        // A row on its way out of the window. Nothing is drawn for it here —
        // past the window's edge there is nothing of ours to draw on, and the
        // window it is heading for lights up instead — so the cursor is what
        // says the gesture is live, exactly as it does for a tab.
        //
        // The carry is remembered here rather than at the end of the function,
        // because the reorder below returns early when the root it was moving
        // goes away, and a gesture that outlives the row it started on is
        // precisely the one still being carried.
        if let Some(held) = carry {
            let down = ui.input(|i| i.pointer.any_down());
            // The pointer is gone from this process entirely (another program
            // took it, the desktop did): there is nothing left to let go of.
            let lost = pointer.is_none();
            if down && !lost {
                ui.ctx().set_cursor_icon(match outside {
                    true => egui::CursorIcon::Move,
                    false => egui::CursorIcon::Grabbing,
                });
            }
            // Let go of outside: the rows go to whichever window was under the
            // pointer, and `DropPaths` waits for one to say so — the same wait,
            // and the same answer when nobody does, that a tab gets.
            if !down && outside {
                actions.push(Action::DropPaths(held.paths.clone()));
            }
            let now = (down && !lost && outside).then(|| crate::state::Carried {
                from: state.win().id,
                at: ui
                    .ctx()
                    .input(|i| i.viewport().inner_rect)
                    .zip(pointer)
                    .map(|(window, at)| window.min + at.to_vec2()),
            });
            if now != state.carrying() {
                actions.push(Action::Carrying(now));
            }
            ui.ctx().data_mut(|d| match down && !lost {
                true => {
                    d.insert_temp(carry_id, held);
                }
                false => d.remove::<Carry>(carry_id),
            });
        }

        // Dragging a root does not reorder anything until it is dropped. The
        // list used to change places under the pointer as it crossed a row,
        // which moved the row that was crossed, which crossed again — a swap
        // per frame, and every root between the two ends sliding while the
        // pointer stood still. What moves now is the row itself, held at the
        // pointer, and a line between two roots saying where it will land; the
        // order changes once, when it is let go, and the rows ease into it.
        if let Some(held) = drag.clone() {
            let from = state.tree().roots.iter().position(|r| *r == held.path);
            let (Some(from), Some(pointer)) = (from, pointer) else {
                // The root was closed out from under the gesture, or the
                // pointer left the window: there is nothing to drop.
                end_drag(ui.ctx(), drag_id, scroll_id);
                return actions;
            };

            // Out of the window, this stops being a reorder: the row is on its
            // way to another window and the carry above is what answers for it.
            // So no line, no ghost and no reorder — a drop line drawn at the
            // pointer's height while the pointer is off the side of the window
            // would be promising a place in the list that letting go there does
            // not give it.
            if outside {
                if !ui.input(|i| i.pointer.any_down()) {
                    drag = None;
                    end_drag(ui.ctx(), drag_id, scroll_id);
                }
                if let Some(held) = drag {
                    ui.ctx().data_mut(|d| d.insert_temp(drag_id, held));
                }
                return actions;
            }

            // Where each root's own row sits in the flattened list, and so
            // where one root's block ends and the next begins. One pass over
            // the rows, and only while a drag is in progress — the rest of the
            // time nothing here asks the question.
            let mut root_rows: Vec<usize> = Vec::new();
            for (index, row) in rows.iter().enumerate() {
                if row.depth == 0 {
                    root_rows.push(index);
                }
            }

            let visible = out.inner_rect;
            let top_of = |index: f32| visible.top() - out.state.offset.y + index * pitch;
            // The row as it is being drawn — held where it was grabbed — and
            // the middle of it, which is what decides where it goes: a row
            // reads as being between the two rows its middle is between.
            // In the list's own lane, for the reason the pinned rows are: a
            // row lifted out of the list must not step sideways as it goes.
            let lane = lane.unwrap_or(visible.x_range());
            let ghost = egui::Rect::from_min_size(
                egui::pos2(lane.min, pointer.y - held.grab),
                Vec2::new(lane.span(), row_h),
            );
            let at = (ghost.center().y - top_of(0.0)) / pitch;

            // The gap it would drop into: the first root whose block the
            // middle has not passed, counted in the list as it is now.
            let mut gap = root_rows.len();
            for (root, &start) in root_rows.iter().enumerate() {
                let end = root_rows.get(root + 1).copied().unwrap_or(rows.len());
                if at < (start + end) as f32 * 0.5 {
                    gap = root;
                    break;
                }
            }
            // A gap below the root's own place is one place higher once the
            // root has been lifted out of the list.
            let to = if gap > from { gap - 1 } else { gap };

            // Painted after the rows and clipped to them, so the line and the
            // row being carried sit above the list without escaping it.
            let painter = ui.painter().with_clip_rect(visible);
            let boundary = root_rows.get(gap).copied().unwrap_or(rows.len());
            // In the gap itself, halfway between the row above and the row
            // below: a line drawn on either row's edge reads as belonging to
            // that row rather than to the space between them.
            let line = (top_of(boundary as f32) - ui.spacing().item_spacing.y * 0.5)
                .clamp(visible.top(), visible.bottom());
            painter.hline(
                visible.x_range(),
                line,
                egui::Stroke::new(metrics.border * 2.0, theme.accent),
            );

            // Carried, not covering: the row is drawn faintly enough to read
            // the list through it, so you can see the rows it is passing over
            // and the line waiting for it underneath.
            let rounding = metrics.rounding(metrics.row_rounding);
            painter.rect_filled(ghost, rounding, theme.chrome_active.gamma_multiply(0.35));
            let row = &rows[root_rows[from]];
            let indent = metrics.row_padding.left;
            let offset = name_offset(metrics);
            painter.text(
                ghost.left_center() + Vec2::new(indent + offset * 0.5, 0.0),
                egui::Align2::CENTER_CENTER,
                glyph(&row.entry, row.expanded),
                egui::FontId::proportional(metrics.icon_size),
                theme.text_dim.gamma_multiply(0.6),
            );
            painter.text(
                ghost.left_center() + Vec2::new(indent + offset + metrics.row_icon_gap, 0.0),
                egui::Align2::LEFT_CENTER,
                &row.entry.name,
                egui::FontId::proportional(13.0),
                theme.text.gamma_multiply(0.6),
            );
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);

            // Held against the top or bottom edge, the list comes to the
            // pointer: a root can be taken past the end of what is on screen
            // without letting go of it. Proportional to how far past the edge
            // the pointer is, and to the time the frame took — never to how
            // many rows there are.
            let margin = row_h;
            let past = if pointer.y < visible.top() + margin {
                pointer.y - (visible.top() + margin)
            } else if pointer.y > visible.bottom() - margin {
                pointer.y - (visible.bottom() - margin)
            } else {
                0.0
            };
            if past != 0.0 {
                let dt = ui.input(|i| i.stable_dt).min(0.1);
                let limit = (rows.len() as f32 * pitch - visible.height()).max(0.0);
                let offset = (out.state.offset.y + past * 8.0 * dt).clamp(0.0, limit);
                ui.ctx().data_mut(|d| d.insert_temp(scroll_id, offset));
                ui.ctx().request_repaint();
            }

            // Let go: the one reorder this gesture makes.
            if !ui.input(|i| i.pointer.any_down()) {
                if to != from {
                    actions.push(Action::MoveRoot { path: held.path, to });
                }
                drag = None;
                end_drag(ui.ctx(), drag_id, scroll_id);
            }
        }

        if let Some(held) = drag {
            ui.ctx().data_mut(|d| d.insert_temp(drag_id, held));
        }

        actions
    }
}

/// Draw one row into the rectangle it has been given: the background it has
/// earned, its icon and its name.
///
/// Shared by the list and by the folders pinned above it, so a pinned folder is
/// the same row it was a moment ago rather than a heading that resembles one —
/// same indent, same glyph, same colours, and it lights up under the pointer
/// the way it did in the list.
fn paint_row(
    painter: &egui::Painter,
    rect: egui::Rect,
    row: &crate::state::filetree::Row<'_>,
    selected: bool,
    lit: f32,
    metrics: &crate::user::theme::Metrics,
    theme: &crate::ui::theme::Theme,
) {
    let indent = metrics.row_padding.left + row.depth as f32 * metrics.row_indent;
    let rounding = metrics.rounding(metrics.row_rounding);
    // Picked is the full colour; lit is the same colour worn thin — the pointer
    // resting on a row, or a locate fading off one. Half a shade apart on
    // purpose: one is a state the row is in, the other is a remark about it.
    if selected {
        painter.rect_filled(rect, rounding, theme.chrome_active);
    } else if lit > 0.0 {
        painter.rect_filled(rect, rounding, theme.chrome_active.gamma_multiply(0.6 * lit));
    }

    // The icon column. A folder's icon *is* its disclosure control — open or
    // shut is the picture, not an arrow beside it — so there is one glyph per
    // row and it comes from the same font as every other icon in the chrome.
    // A file is quieter than a folder, which is what makes the shape of a
    // directory readable at a glance — but not when it is the row you picked:
    // the selection paints the row in `chrome_active`, and dim text on it is
    // the one combination here with nothing between the letters and their
    // background. A chosen file says so at the folders' weight.
    let color: Color32 = if row.entry.is_dir || selected {
        theme.text
    } else {
        theme.text_dim
    };
    let offset = name_offset(metrics);
    let icon_at = rect.left_center() + Vec2::new(indent + offset * 0.5, 0.0);
    if row.loading {
        painter.circle_stroke(icon_at, 3.5, egui::Stroke::new(1.2, theme.text_dim));
    } else {
        painter.text(
            icon_at,
            egui::Align2::CENTER_CENTER,
            glyph(&row.entry, row.expanded),
            egui::FontId::proportional(metrics.icon_size),
            theme.text_dim,
        );
    }
    painter.text(
        rect.left_center() + Vec2::new(indent + offset + metrics.row_icon_gap, 0.0),
        egui::Align2::LEFT_CENTER,
        &row.entry.name,
        egui::FontId::proportional(13.0),
        color,
    );
}

/// What a click, a double click or a right click on a row means. Shared with
/// the pinned folders for the same reason the painting is: a folder at the top
/// of the list answers the pointer the way it does anywhere else in it.
#[allow(clippy::too_many_arguments)]
fn row_input(
    state: &crate::state::AppState,
    response: &egui::Response,
    rect: egui::Rect,
    row: &crate::state::filetree::Row<'_>,
    root: Option<std::path::PathBuf>,
    selected: bool,
    modifiers: egui::Modifiers,
    metrics: &crate::user::theme::Metrics,
    actions: &mut Vec<Action>,
) {
    // Right-clicking inside the selection acts on the whole of it;
    // right-clicking outside it acts on the row that was clicked and on
    // nothing else — `carried_paths` says which, from the same `selected` the
    // row is drawn with, so what the menu will act on is what is lit. The
    // selection is not touched either way: a menu on one row is not a reason to
    // throw away the rows the user had gathered, and they can see it did not.
    crate::ui::context_menu::attach(
        state,
        response,
        MenuId::Tree,
        Target::Paths(carried_paths(state, row, selected)),
        actions,
    );

    // The icon column expands: the icon *is* the folder's disclosure control,
    // and which half of the row was hit is a position, not a chord — so it is
    // decided here and nowhere else. Everything that *is* a chord comes out of
    // `mousemap-tree.json` below, which is why walking the tree with the
    // pointer can be rebound without touching this file.
    let indent = metrics.row_padding.left + row.depth as f32 * metrics.row_indent;
    let on_icon = response
        .interact_pointer_pos()
        .is_some_and(|pos| pos.x < rect.left() + indent + name_offset(metrics));
    if response.clicked() && row.entry.is_dir && on_icon {
        actions.push(Action::ToggleDir {
            root: root.clone(),
            path: row.entry.path.clone(),
        });
        return;
    }

    // And the rest is the map's. The row is the target — the place, not just
    // the path, because a folder shown under two roots is two rows — so the
    // same command name works from a chord here, from the context menu and
    // from the palette.
    let Some(place) = state.tree().place_in(root.as_deref(), &row.entry.path) else {
        return;
    };
    let clicked = Target::Row(place);
    let mut resolve = |button: crate::keymap::Button, count: u8| {
        if let Some(command) = state.tree_keymap.click(modifiers, button, count) {
            actions.extend(command.to_action_for(state, &clicked));
        }
    };
    // A double click is a click first, and egui reports both: the click picks
    // the row and the double opens it, which is the pair of gestures a file
    // manager has and the reason opening never loses the selection.
    if response.clicked() {
        resolve(crate::keymap::Button::Left, 1);
    }
    if response.double_clicked() {
        resolve(crate::keymap::Button::Left, 2);
    }
    if response.middle_clicked() {
        resolve(crate::keymap::Button::Middle, 1);
    }
}

/// What a gesture on a row acts on: the whole selection when the row it started
/// on is part of it, and that row alone when it is not — which is what a file
/// manager does, and what a right-click has always done here. So dragging a row
/// out of the tree takes what right-clicking it would act on, selection or no
/// selection, and there is one rule rather than two that have to agree.
///
/// `targets` is the selection with what an already selected folder covers
/// dropped: dragging `folder/` and `folder/a.rs` together hands over the folder,
/// which is the thing that contains the other.
fn carried_paths(
    state: &crate::state::AppState,
    row: &crate::state::filetree::Row<'_>,
    selected: bool,
) -> Vec<std::path::PathBuf> {
    match selected {
        true => state.tree().targets(),
        false => vec![row.entry.path.clone()],
    }
}

/// Rows part-way out of the window, on their way to another one. Paths, because
/// that is all the window they land in needs: a folder joins its sidebar and a
/// file opens in it, and neither is anything to do with the row that was
/// grabbed — which may have been scrolled away, or closed, by the time the
/// pointer lets go.
#[derive(Clone, PartialEq)]
struct Carry {
    paths: Vec<std::path::PathBuf>,
}

/// A root part-way through being dragged somewhere else in the list: which one
/// it is, and how far down it the pointer took hold, so it can be drawn where
/// the hand is holding it rather than centred on the pointer.
///
/// Held by path, not by index: what is being dragged is a folder, and the list
/// it is in can change underneath the gesture — a watcher, another window, or
/// the drop itself.
#[derive(Clone)]
struct RootDrag {
    path: std::path::PathBuf,
    grab: f32,
}

/// Forget everything the gesture was keeping: the root, and the scroll it was
/// asking the list for. Left behind, the offset would pin the tree where the
/// drag left it the next time one started.
fn end_drag(ctx: &egui::Context, drag_id: egui::Id, scroll_id: egui::Id) {
    ctx.data_mut(|d| {
        d.remove::<RootDrag>(drag_id);
        d.remove::<f32>(scroll_id);
    });
}
