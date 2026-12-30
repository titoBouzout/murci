use egui::{Color32, Sense, Vec2};

use crate::keymap::command::{Command, Target};
use crate::state::AppState;
use crate::state::filetree::Ask;
use crate::state::action::Action;
use crate::ui::Ctx;
use crate::user::menus::MenuId;

use super::Panel;
use crate::ui::ink;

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

/// The icon of a row: a folder says whether it is open, and a link of either
/// kind says so on the icon itself, so there is one column whatever the row is.
#[derive(Clone, Copy, PartialEq)]
struct Mark {
    glyph: &'static str,
    linked: bool,
    /// Open here, with changes its file does not have.
    unsaved: bool,
}

impl Mark {
    fn of(entry: &crate::state::filetree::FsEntry, expanded: bool, unsaved: bool) -> Mark {
        use crate::ui::icon;
        let glyph = match (entry.is_dir, expanded) {
            (true, true) => icon::FOLDER_OPEN,
            (true, false) => icon::FOLDER,
            (false, _) => icon::FILE,
        };
        Mark { glyph, linked: entry.is_link, unsaved }
    }

    /// `corner` is the color of what is over the icon: the chain, or the dot.
    fn paint(self, painter: &egui::Painter, center: egui::Pos2, size: f32, color: Color32, corner: Color32, paper: Color32) {
        match (self.unsaved, self.linked) {
            (true, _) => ink::dotted(painter, center, self.glyph, size, color, corner, paper),
            (false, true) => ink::linked(painter, center, self.glyph, size, color, corner, paper),
            (false, false) => ink::mark(painter, center, self.glyph, size, color),
        }
    }
}

/// The list as a thing to scroll: how tall a row is, how far apart they are,
/// how much of it can be seen, and whether the folders above a row are pinned
/// over the top of it.
///
/// Here, as numbers, so where the list has to go for a row to be *seen* is a
/// function that can be asked rather than three lines in the middle of a render
/// pass. It is the one piece of this that cannot be checked by reading — the
/// pinned stack covers the top of the list, the offset it measures against is
/// the one the list ended last frame, and neither is visible from the code that
/// draws a row.
struct Viewport {
    /// Top of one row to the top of the next: the row plus the gap under it.
    pitch: f32,
    row_h: f32,
    /// How tall the list is on screen.
    seen: f32,
    /// Whether a row's open ancestors are pinned to the top of the list.
    sticky: bool,
}

impl Viewport {
    /// Where the list has to be scrolled to for the row at `index` to be seen,
    /// given where it is now (`was`) and how deep the row is.
    ///
    /// [`Ask::Locate`] puts it in the middle: the user has lost the file, and
    /// the middle is where the eye goes. [`Ask::Show`] moves the list as little
    /// as it can — the row is already on screen most of the time, and a list
    /// that jumped under the hand every arrow key would be unreadable.
    fn offset_for(&self, ask: Ask, was: f32, index: usize, depth: usize) -> f32 {
        let top = index as f32 * self.pitch;
        match ask {
            Ask::Locate => self.on_a_row((top - (self.seen - self.row_h) * 0.5).max(0.0)),
            Ask::Show => {
                // The top of the list is not the top of what can be seen: the
                // pinned folders stand there, one per level above this row, and
                // a row scrolled to the very top lands *behind* them. So the
                // edge measured against is under the stack — as many rows down
                // as the row is deep, which is the chain that will be pinned by
                // the time it gets there. Never more than the list is tall, or
                // a deep row would push itself off the bottom to clear a stack
                // that could not fit anyway.
                let under = match self.sticky {
                    true => (depth as f32 * self.pitch).min((self.seen - self.row_h).max(0.0)),
                    false => 0.0,
                };
                // Above that edge: scroll up to it. Below the bottom: scroll
                // down to it. Between them: leave the list where it is.
                //
                // Each bound rounded the way it can afford — the one the
                // list may not pass downwards, the one it has to clear
                // upwards — so a follow answers in whole rows like every other
                // way the list moves, and lands where it would have settled
                // anyway rather than being pulled off it a moment later.
                let at_most = ((top - under) / self.pitch).floor() * self.pitch;
                let at_least = ((top + self.row_h - self.seen) / self.pitch).ceil() * self.pitch;
                was.min(at_most).max(at_least).max(0.0)
            }
        }
    }

    /// `offset` moved to the nearest place a row begins.
    ///
    /// Where the list is allowed to come to rest: every row on screen is then
    /// a whole one, and — the reason it matters here rather than in a list
    /// without pinned folders — the seam under the stack falls exactly where a
    /// row starts. Left anywhere else, the top edge cuts a row, and when what
    /// it cuts is the gap between two of them the stack ends in a band of
    /// empty sidebar that grows and shrinks by `pitch - row_h` as the list
    /// moves.
    fn on_a_row(&self, offset: f32) -> f32 {
        (offset / self.pitch).round() * self.pitch
    }
}

pub struct FileTreePanel;

impl Panel for FileTreePanel {
    /// The narrowest the sidebar can be with every open row's name whole.
    /// Proportional to what the user has expanded — which is what it has to
    /// measure, and it only runs when they ask for it by double-clicking the
    /// edge, never per frame.
    fn preferred_width(&self, cx: &Ctx<'_>, ctx: &egui::Context) -> Option<f32> {
        let rows = cx.state.tree().visible_rows();
        if rows.is_empty() {
            return None;
        }
        let metrics = &cx.state.theme().metrics;
        let font = egui::FontId::proportional(cx.state.ui_font_size());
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
        if state.tree().roots().is_empty() {
            actions.extend(nothing_open(state, ui));
            return actions;
        }

        // No title and no buttons: a folder is a row in the tree like any
        // other folder, and refreshing it is a command like anything else. The
        // tree watches the directories it is showing, so the button was for a
        // case the watches already cover.

        // Only what the user has actually expanded, then virtualized on top of
        // that — so the row count is bounded twice over.
        let metrics = &theme.metrics;
        let rows = state.tree().visible_rows();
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

        // The list as something to scroll, once, for everything that has to
        // move it: the follow below and the settle at the end of the frame.
        let view = Viewport {
            pitch,
            row_h,
            seen: ui.available_height(),
            sticky: state.settings().tree_sticky_parents,
        };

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

        // What the tree has asked of the screen: put a row where it can be
        // seen, and — when the user asked *where* a file is — say which row
        // that was. The row may not exist yet when the request is made, since
        // the folders holding it are still being listed, so it stands until it
        // can be filled or until nothing is left to list.
        //
        // One block for both kinds, because they are one question asked twice
        // over: which row, and how much moving the list is worth.
        let offset_id = ui.scope_id().with("tree-offset");
        let settle_id = ui.scope_id().with("tree-settle");
        let since_id = ui.scope_id().with("tree-blink-since");
        // Where the list ended last frame, and what it still owes to come to
        // rest on a row — both worked out at the end of the frame below, where
        // the scroll area has said where it actually went.
        let was: f32 = ui.ctx().data(|d| d.get_temp(offset_id)).unwrap_or(0.0);
        let owed: f32 = ui.ctx().data(|d| d.get_temp(settle_id)).unwrap_or(0.0);
        let mut located: Option<(std::path::PathBuf, f32)> = None;
        // Whether the tree moved the list itself this frame, which is the one
        // thing the settle below gives way to. Not "is there a request" — a
        // locate stands for as long as its row blinks, and the list is
        // free to be scrolled away from meanwhile.
        let mut followed = false;
        if let Some((ask, wanted)) = state.tree().asked() {
            let found = rows.position(wanted, None);
            let mut scroll_to = |area: egui::ScrollArea, index: usize| {
                followed = true;
                area.vertical_scroll_offset(view.offset_for(ask, was, index, rows.get(index).map_or(0, |row| row.depth)))
            };
            match (ask, found) {
                // The keyboard's: move the list and be done with it, on the
                // frame the row exists.
                (Ask::Show, Some(index)) => {
                    area = scroll_to(area, index);
                    actions.push(Action::TreeAskDone);
                }
                // A locate says *which* row as well as where it is: the row
                // blinks softly while the eye arrives. So this one outlives its
                // scroll, and the last blink is what ends it.
                //
                // The clock starts when the row turns up, not when the locate
                // was asked for: the folders holding it may still be listing,
                // and a blink that spent its life on a row that did not exist
                // would say nothing. It is also what says the scroll has
                // happened — the list has to be free to be scrolled away from
                // while the row is still blinking. Timed from the frame
                // rather than from an instant in `AppState`, because nothing in
                // the state ticks: a window that is not drawing is not fading
                // anything.
                (Ask::Locate, Some(index)) => {
                    let now = ui.input(|i| i.time);
                    let at = match ui.ctx().data(|d| d.get_temp::<(std::path::PathBuf, f64)>(since_id)) {
                        Some((was, at)) if was == wanted => at,
                        _ => {
                            area = scroll_to(area, index);
                            ui.ctx()
                                .data_mut(|d| d.insert_temp(since_id, (wanted.to_path_buf(), now)));
                            now
                        }
                    };
                    // Not `tree_animation`: that is about rows sliding to
                    // where they belong, which is the interface being pleasant.
                    // This is the editor answering a question the user asked —
                    // it has to be *seen*, and a mark that blinks out between
                    // two frames is the one that is missed. Turning motion off
                    // is not asking to be told less.
                    let glow = blink(now - at);
                    located = glow.map(|glow| (wanted.to_path_buf(), glow));
                    match glow.is_none() {
                        // Done, and the clock with it: left behind, it would
                        // say the *next* locate of this row had already been
                        // answered, and that one would not scroll.
                        true => {
                            ui.ctx().data_mut(|d| d.remove::<(std::path::PathBuf, f64)>(since_id));
                            actions.push(Action::TreeAskDone);
                        }
                        // Nothing else on screen is moving while it blinks, so
                        // the frames it needs are asked for.
                        false => ui.ctx().request_repaint(),
                    }
                }
                // Nothing left to list and still no row: the path is not in the
                // tree at all, so stop looking rather than scan for it forever.
                (_, None) if state.tree_cache.nothing_loading() => {
                    actions.push(Action::TreeAskDone)
                }
                (_, None) => {}
            }
        }

        // Typing at the tree goes to the row that starts with it — the reflex
        // everyone has in a file manager, and the one thing here that cannot be
        // a binding, because it is *every* letter rather than a chord. So it is
        // read here, from the text the maps did not claim: dispatch has already
        // taken the chords it wanted, and the editor gives up the keyboard
        // while the sidebar has it, so what is left is what was typed at the
        // tree.
        //
        // The word being typed is a gesture in progress, so it lives in egui's
        // scratch memory beside the drags rather than in `AppState`: a pause
        // ends it, and nothing outside this list ever asks what it was.
        // Not while something is being typed into a *field* — the shelf's, a
        // popup's. The maps already leave bare keys to a focused text field
        // (`Keymap::dispatch_for`), and this reads what the maps left, so
        // without the same test the tree would go on eating every letter of a
        // search somebody was typing two rows above it.
        if state.tree_has_keyboard() && !ui.ctx().text_edit_focused() {
            // Long enough to spell a word at typing speed, short enough that
            // coming back to the keyboard starts a new one.
            const PAUSE: f64 = 1.0;
            let typed: String = ui.input_mut(|i| {
                let mut typed = String::new();
                i.events.retain(|event| match event {
                    // Only what a letter is: the modifiers are the maps' and
                    // the control characters are nobody's.
                    egui::Event::Text(text)
                        if !text.is_empty() && !text.chars().any(char::is_control) =>
                    {
                        typed.push_str(text);
                        false
                    }
                    _ => true,
                });
                typed
            });
            if !typed.is_empty() {
                let now = ui.input(|i| i.time);
                let word_id = ui.scope_id().with("tree-typed");
                let typed = typed.to_lowercase();
                let was: Option<(String, f64)> = ui.ctx().data(|d| d.get_temp(word_id));
                let word = was
                    .filter(|(_, at)| now - at < PAUSE)
                    .map(|(word, _)| word)
                    // The same letter again is not a longer word, it is "the
                    // next one of those": `ss` matches nothing anybody named a
                    // file, and cycling through the files beginning with `s` is
                    // what the second press meant.
                    .filter(|word| *word != typed);
                let restart = word.is_none();
                let prefix = word.unwrap_or_default() + &typed;
                ui.ctx()
                    .data_mut(|d| d.insert_temp(word_id, (prefix.clone(), now)));
                actions.push(Action::TreeSeek { prefix, restart });
            }
        }

        // How far into a blink a row is: none of it, but for the one located.
        let glow_of = |row: &crate::state::filetree::Row| match &located {
            Some((path, glow)) if *path == row.entry.path => *glow,
            _ => 0.0,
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
        let drag_id = ui.scope_id().with("root-drag");
        let scroll_id = ui.scope_id().with("root-drag-scroll");
        let mut drag: Option<RootDrag> = ui.ctx().data(|d| d.get_temp(drag_id));
        // And what any row's drag is carrying, for as long as it lasts. Kept
        // beside the root drag rather than folded into it because the two are
        // different gestures on one press: a root dragged up the list reorders
        // it, and *anything* dragged out of the window goes to another window.
        // Which of them it is is not known until the pointer says so, so both
        // are alive at once and each answers for the half of the screen it is
        // about.
        let carry_id = ui.scope_id().with("tree-carry");
        let mut carry: Option<Carry> = ui.ctx().data(|d| d.get_temp(carry_id));
        // Dragging against an edge scrolls the list, and the scroll it asked
        // for last frame is what this frame's area starts at — the offset can
        // only be *given* to a scroll area before it is built.
        if drag.is_some()
            && let Some(offset) = ui.ctx().data(|d| d.get_temp::<f32>(scroll_id)) {
                area = area.vertical_scroll_offset(offset);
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
        // The sidebar itself, not the room this panel was given inside it: the
        // frame's inner margin is the sidebar's own padding, and a row let go of
        // on that margin was let go of on the sidebar and not past it.
        let sidebar = {
            let pad = metrics.sidebar_padding;
            let room = ui.max_rect();
            egui::Rect::from_min_max(
                room.min - Vec2::new(pad.left, pad.top),
                room.max + Vec2::new(pad.right, pad.bottom),
            )
        };

        // Where a row in the list actually lands, taken from the first one
        // drawn rather than worked out again. A scroll area rounds the origin
        // it gives its content to whole pixels, and the rect it reports back
        // is not rounded — so a pinned row placed from the reported rect sits
        // up to a pixel to the side of the row it is standing in for, and the
        // folder slides sideways at the moment it sticks.
        let mut lane: Option<egui::Rangef> = None;
        // A list of rows scrolls by rows: what the list owes is paid once it
        // has come to a stop, which is what `owed` already means. Not while
        // something has hold of the pointer — a scrollbar being dragged, a row
        // being carried — because a list that snapped under the hand would be
        // fighting the hand; not while a drag is scrolling the list at the
        // edge; and not on a frame the tree has moved the list itself, which
        // answers in whole rows already and has the say over where it goes.
        // Left unpaid it stands: the offset has not moved, so the same debt is
        // worked out again at the end of this frame.
        //
        // Through egui's own scroll animation rather than by writing the
        // offset, so the list eases the last few points instead of jumping
        // under the eye — and so a wheel notch arriving mid-ease cancels it,
        // which is what scrolling again means.
        let settle = match !ui.ctx().egui_is_using_pointer() && drag.is_none() && !followed {
            true => owed,
            false => 0.0,
        };
        let unsaved = state.unsaved_paths();
        let out = area.show_rows(ui, row_h, rows.len(), |ui, range| {
            if settle != 0.0 {
                ui.scroll_with_delta(Vec2::new(0.0, -settle));
            }
            for index in range {
                let Some(row) = rows.get(index) else { break };
                let row = &row;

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
                    ui.scope_id().with(("tree-slot", row.root, &row.entry.path)),
                    index as f32,
                    if state.settings().tree_animation { 0.12 } else { 0.0 },
                );
                let rect = slot.translate(Vec2::new(0.0, (shown - index as f32) * pitch));
                // The row the pointer is on, as a row: which root it hangs
                // under decides whether *this* copy of the folder is picked.
                let root = state.tree().roots().get(row.root).cloned();
                let selected = root
                    .as_deref()
                    .is_some_and(|root| state.tree().is_selected(root, &row.entry.path));
                // A drag takes hold of the row where the pointer landed on it,
                // and remembers where on the row that was: the row rides under
                // the pointer for as long as the gesture lasts instead of
                // snapping its middle to it.
                if response.drag_started()
                    && let Some(at) = response.interact_pointer_pos()
                {
                    took = Some(take(state, rows, row, selected, at, rect));
                    if row.depth == 0 {
                        started = Some(RootDrag {
                            path: row.entry.path.clone(),
                            grab: at.y - rect.top(),
                        });
                    }
                }
                // A root or open folder that cannot be listed is faint, and says why
                // under the pointer. It has no rows, so it is never pinned.
                let listing = if row.expanded || row.depth == 0 { state.tree_cache.listing(&row.entry.path) } else { None };
                let unlisted = listing.and_then(|listing| listing.error.as_ref());
                if let Some(why) = unlisted {
                    crate::ui::tooltip::on(state, &response, why.to_string());
                }
                paint_row(
                    ui.painter(),
                    rect,
                    row,
                    selected,
                    response.hovered(),
                    glow_of(row),
                    unlisted.is_some() || state.is_cut(&row.entry.path),
                    unsaved.contains(row.entry.path.as_path()),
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
        // against, and how far it can go — egui's own two numbers for that, so
        // the end of the list here is the end it will enforce.
        let ended = out.state.clamped_offset().y;
        let room = (out.content_size.y - out.inner_rect.height()).max(0.0);
        // And what it owes from there. Only once it has stopped moving: the
        // distance to the nearest row is measured against where the list came
        // to rest, not against somewhere it is passing through. Nothing owed
        // at the end of the list — the last row is flush with the bottom there
        // and a boundary is behind it, so settling onto one would put the end
        // of the list out of reach for good.
        // Nothing owed on the frame the debt was handed over either: the
        // offset does not move until the animation carrying it does, and
        // asking twice for the same few points would ask for them from where
        // the first ask had already got to.
        let owe = match settle == 0.0 && (ended - was).abs() < 0.5 && ended < room - 0.5 {
            true => view.on_a_row(ended).clamp(0.0, room) - ended,
            false => 0.0,
        };
        // One float per sidebar each, written where every other gesture in
        // progress is kept.
        ui.ctx().data_mut(|d| {
            d.insert_temp(offset_id, ended);
            d.insert_temp(settle_id, if owe.abs() < 0.5 { 0.0 } else { owe });
        });

        // The first y past the last row. Below it is the tree's blank: sidebar
        // that is not a row, which is the one place in it that is not already
        // about some file. Asked once — the drop below reads the same number,
        // and two answers to "is the pointer off the rows" would be two things
        // that can disagree.
        let end = out.inner_rect.top() - ended + rows.len() as f32 * pitch;

        // Double-clicking that blank adds a folder to the sidebar: the gesture
        // a file manager has for the empty part of a list, and the one thing
        // there is to do in a place that is about no file in particular.
        //
        // Not a chord in `mousemap-tree.json` with the others, for the reason
        // the icon column is not one either: those are about the row under the
        // pointer, and this one is about there being no row — where in the list
        // the pointer landed, which a chord cannot say. It still resolves the
        // *command*, so it raises exactly the dialog Add Folder raises from the
        // palette, and rebinding what a double click means on a row leaves it
        // alone.
        let blank = egui::Rect::from_min_max(
            egui::pos2(out.inner_rect.left(), end.max(out.inner_rect.top())),
            out.inner_rect.max,
        );
        if blank.height() > 0.0 {
            let response = ui.interact(blank, ui.scope_id().with("tree-blank"), Sense::click());
            if response.double_clicked() {
                actions.extend(
                    crate::keymap::command::Command::AddFolder.to_action_for(state, &Target::None),
                );
            }
        }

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
            let top_of = |index: usize| visible.top() - ended + index as f32 * pitch;
            let slot = |depth: usize| visible.top() + depth as f32 * pitch;

            // The row the top edge cuts through. Everything above it is off
            // screen, so its ancestors are the folders that have gone.
            let first = ((ended / pitch).floor().max(0.0) as usize)
                .min(rows.len().saturating_sub(1));
            // Which folder holds each place, one per level: `chain[d]` is the
            // row pinned at depth `d`.
            let mut chain: Vec<usize> = rows.above(first);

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
            while let Some(row) = rows.get(index) {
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
                .and_then(|index| Some((rows.get(index)?.depth, top_of(index))))
                .filter(|(depth, _)| *depth <= deepest);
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
                    let row = rows.get(index)?;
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
                    Some((row, rect))
                };
                for &(index, y) in leaving.iter().rev() {
                    let Some((row, rect)) = draw(index, y) else { continue };
                    let row = &row;
                    let root = state.tree().roots().get(row.root).cloned();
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
                        false,
                        glow_of(row),
                        state.is_cut(&row.entry.path),
                        unsaved.contains(row.entry.path.as_path()),
                        metrics,
                        theme,
                    );
                }
                for &(index, y) in stack.iter().rev() {
                    let Some((row, rect)) = draw(index, y) else { continue };
                    let row = &row;
                    let root = state.tree().roots().get(row.root).cloned();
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
                        ui.scope_id().with(("tree-sticky", row.root, &row.entry.path)),
                        Sense::click_and_drag(),
                    );
                    if response.drag_started()
                        && let Some(at) = response.interact_pointer_pos()
                    {
                        carry = Some(take(state, rows, row, selected, at, rect));
                        if row.depth == 0 {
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
                        response.hovered(),
                        glow_of(row),
                        state.is_cut(&row.entry.path),
                        unsaved.contains(row.entry.path.as_path()),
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
        let below = room - ended;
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

        actions.extend(order_button(state, ui, out.inner_rect, row_h));

        // Where the gesture would land if it were let go now. Asked once, and
        // it decides all three things that follow: whether what is being
        // carried lines up with the list, whether the reorder below is on at
        // all, and what letting go actually does.
        let landing = pointer
            .map(|at| {
                let list = out.inner_rect;
                match (outside, sidebar.contains(at), list.contains(at) && at.y < end) {
                    (true, _, _) => Landing::Away,
                    (_, false, _) => Landing::Window,
                    (_, _, true) => Landing::Rows,
                    _ => Landing::Blank,
                }
            })
            // No pointer at all — another program took it. Nothing has landed
            // anywhere, which is what the list itself means here.
            .unwrap_or(Landing::Rows);

        // A row on its way somewhere: out of the window, or up the list. The
        // rows themselves are drawn under the pointer, faded, wherever it has
        // taken them — over the list, over the document, over the tabs — which
        // is the only thing that says *what* is being carried while it is
        // anywhere but the row it came from. Past the window's edge they are
        // drawn into a window of their own that follows the pointer across the
        // desktop — `ui::carried`, exactly as for a tab — over the top of the
        // window they are heading for, which lights up under them.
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
            if let Some(at) = pointer.filter(|_| down && !lost) {
                let lane = lane.unwrap_or(out.inner_rect.x_range());
                // The block lines itself up with the list exactly where letting
                // go would put it *in* the list, and follows the pointer freely
                // everywhere else. A root being reordered is over the rows it is
                // being placed between, so it lines up there; anything else over
                // those rows is only passing across them — snapping it into the
                // column would say it was about to land on the row under it,
                // which is not a thing this list does. The blank under the last
                // row is the one place a row can be dropped *into* the tree, so
                // that is where it lines up.
                let magnet = match landing {
                    Landing::Rows => drag.is_some(),
                    Landing::Blank => true,
                    _ => false,
                };
                let (x, width) = match magnet {
                    true => (lane.min, lane.span()),
                    false => (at.x - held.grab.x, held.width),
                };
                let block = egui::Rect::from_min_size(
                    egui::pos2(x, at.y - held.grab.y),
                    Vec2::new(width, row_h * carried_lines(&held) as f32),
                );
                #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                let what = crate::ui::Carrying::Paths(held.paths.clone());
                crate::ui::carried(ui.ctx(), state.win().id, block, at, #[cfg(any(target_os = "linux", target_os = "macos", windows))] what, |painter, block| {
                    paint_carried(painter, block, row_h, &held, metrics, theme);
                });
            }
            // Let go: what that means is where it landed.
            //
            // Outside the window the rows go to whichever window was under the
            // pointer, and `DropPaths` waits for one to say so — the same wait,
            // and the same answer when nobody does, that a tab gets. Inside it
            // but out of the sidebar — over the tabs, the document — there is
            // nothing to wait for, since the window under the pointer is this
            // one and it already has them: they become a window of their own,
            // exactly as a tab pulled into the middle of the screen does. On the
            // blank under the last row they are given to *this* tree, a folder
            // as a root of it and a file opened here — except for a root being
            // reordered, which is being put last in the list and is the
            // reorder's business below.
            if !down {
                let paths = || held.paths.clone();
                let landed = match landing {
                    Landing::Away => Some(Action::DropPaths(paths())),
                    Landing::Window => Some(Action::PathsToNewWindow(paths())),
                    Landing::Blank if drag.is_none() => Some(Action::TakePaths(paths())),
                    _ => None,
                };
                actions.extend(landed);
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
            let from = state.tree().roots().iter().position(|r| *r == held.path);
            let (Some(from), Some(pointer)) = (from, pointer) else {
                // The root was closed out from under the gesture, or the
                // pointer left the window: there is nothing to drop.
                end_drag(ui.ctx(), drag_id, scroll_id);
                return actions;
            };

            // Off the list, this stops being a reorder: the row is on its way to
            // another window, or to one of its own, and the carry above is what
            // answers for it. So no line and no reorder — a drop line drawn at
            // the pointer's height while the pointer is out over the document
            // would be promising a place in the list that letting go there does
            // not give it.
            if !matches!(landing, Landing::Rows | Landing::Blank) {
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
            // where one root's block ends and the next begins.
            let root_rows: Vec<usize> = rows.roots().collect();

            let visible = out.inner_rect;
            let top_of = |index: f32| visible.top() - ended + index * pitch;
            // Where the row is being carried — held where it was grabbed — and
            // the middle of it, which is what decides where it goes: a row
            // reads as being between the two rows its middle is between. The
            // carry above is what draws it; this is the same first row, worked
            // out the same way, because the line has to promise a place for the
            // row the user can see.
            let at = (pointer.y - held.grab + row_h * 0.5 - top_of(0.0)) / pitch;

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

            // On the layer the carried rows are drawn on, and after them, so the
            // line is over the block rather than under it: the two meet exactly
            // when the pointer is on the place it is asking about, which is the
            // moment the line has something to say. Clipped to the list, which
            // the block deliberately is not — a place in this list is the one
            // thing that cannot be promised outside it.
            let painter = crate::ui::carried_layer(ui.ctx(), state.win().id).with_clip_rect(visible);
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
                let offset = (ended + past * 8.0 * dt).clamp(0.0, limit);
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

/// The button that says what the rows are in order of, over the end of the first
/// one: on a paper of its own, for a name may run under it.
fn order_button(state: &AppState, ui: &mut egui::Ui, list: egui::Rect, row_h: f32) -> Vec<Action> {
    let mut actions = Vec::new();
    let right = list.right() - ui.spacing().scroll.bar_width;
    let rect = egui::Rect::from_min_max(egui::pos2(right - row_h, list.top()), egui::pos2(right, list.top() + row_h));
    ui.painter().rect_filled(rect, state.theme().metrics.rounding(state.theme().metrics.row_rounding), state.theme().sidebar);
    let response = crate::ui::button::icon_at(state, ui, rect, ui.scope_id().with("tree-order"), crate::ui::icon::SORT, "Order of the files");
    crate::ui::context_menu::show(state, egui::Popup::menu(&response), MenuId::Order, || Target::None, &mut actions);
    actions
}

/// How strong a located row's blink is at its brightest: seen, but soft.
const GLOW: f32 = 0.14;

/// How bright a located row is, `elapsed` seconds after it turned up, or `None`
/// once it is done. It swells and fades rather than flashing on and off.
fn blink(elapsed: f64) -> Option<f32> {
    const PERIOD: f64 = 0.8;
    const TIMES: f64 = 3.0;
    let turn = elapsed / PERIOD;
    (turn < TIMES).then(|| (0.5 - 0.5 * (turn * std::f64::consts::TAU).cos()) as f32)
}

/// Draw one row into the rectangle it has been given: the background it has
/// earned, its icon and its name.
///
/// Shared by the list and by the folders pinned above it, so a pinned folder is
/// the same row it was a moment ago rather than a heading that resembles one —
/// same indent, same glyph, same colours, and it lights up under the pointer
/// the way it did in the list.
// Each one is a separate fact about this row that the caller
// already has in hand. Bundling them into a struct would be the same list
// written twice — once to fill it in and once to read it out.
#[expect(clippy::too_many_arguments, reason = "each is a thing of its own that the caller has in hand")]
fn paint_row(
    painter: &egui::Painter,
    rect: egui::Rect,
    row: &crate::state::filetree::Row,
    selected: bool,
    hovered: bool,
    glow: f32,
    faint: bool,
    unsaved: bool,
    metrics: &crate::user::theme::Metrics,
    theme: &crate::ui::theme::Theme,
) {
    let indent = metrics.row_padding.left + row.depth as f32 * metrics.row_indent;
    let rounding = metrics.rounding(metrics.row_rounding);
    // Picked is `selection` and under the pointer is `chrome_active`, as in
    // every list here.
    let paper = match (selected, hovered) {
        (true, _) => theme.selection,
        (false, true) => theme.chrome_active,
        (false, false) => theme.sidebar,
    };
    if selected || hovered {
        painter.rect_filled(rect, rounding, paper);
    }
    // Over whichever of those it has, in a shade of the text: that shows on
    // every background a name can be read on, so a picked row blinks too.
    if glow > 0.0 {
        painter.rect_filled(rect, rounding, theme.text.gamma_multiply(GLOW * glow));
    }

    // The icon column. A folder's icon *is* its disclosure control — open or
    // shut is the picture, not an arrow beside it — so there is one glyph per
    // row and it comes from the same font as every other icon in the chrome.
    // A file is quieter than a folder, which is what makes the shape of a
    // directory readable at a glance — but not when it is the row you picked:
    // the selection paints the row in `selection`, and dim text on it is
    // the one combination here with nothing between the letters and their
    // background. A chosen file says so at the folders' weight.
    let mut color: Color32 = if row.entry.is_dir || selected {
        theme.text
    } else {
        theme.text_dim
    };
    // A row that has been cut is on its way somewhere else, and says so by
    // going faint — the same thing a file manager does, and the only sign the
    // user has of what a paste is about to move. A shade of the colour it
    // would have been, so it follows the theme rather than naming one. A folder
    // that cannot be listed goes faint the same way.
    let mut icon = theme.text_dim;
    let mut chain = theme.text;
    if faint {
        color = color.gamma_multiply(0.45);
        icon = icon.gamma_multiply(0.45);
        chain = chain.gamma_multiply(0.45);
    }
    let offset = name_offset(metrics);
    let icon_at = rect.left_center() + Vec2::new(indent + offset * 0.5, 0.0);
    if row.loading {
        painter.circle_stroke(icon_at, 3.5, egui::Stroke::new(1.2, icon));
    } else {
        Mark::of(&row.entry, row.expanded, unsaved).paint(painter, icon_at, metrics.icon_size, icon, if unsaved { theme.accent } else { chain }, paper);
    }
    ink::caption(
        painter,
        rect.left_center() + Vec2::new(indent + offset + metrics.row_icon_gap, 0.0),
        egui::Align::Min,
        &row.entry.name,
        &egui::FontId::proportional(metrics.ui_font_size),
        color,
    );
}

/// What a click, a double click or a right click on a row means. Shared with
/// the pinned folders for the same reason the painting is: a folder at the top
/// of the list answers the pointer the way it does anywhere else in it.
#[expect(clippy::too_many_arguments, reason = "each is a thing of its own that the caller has in hand")]
fn row_input(
    state: &crate::state::AppState,
    response: &egui::Response,
    rect: egui::Rect,
    row: &crate::state::filetree::Row,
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
    let indent = metrics.row_padding.left + row.depth as f32 * metrics.row_indent;
    let is_asked = state.win().is_menu_due
        && state.tree_has_keyboard()
        && state.tree().cursor().is_some_and(|at| at.path == row.entry.path && Some(&at.root) == root.as_ref());
    crate::ui::context_menu::attach(
        state,
        response,
        MenuId::Tree,
        || Target::Paths(carried_paths(state, row, selected)),
        is_asked.then(|| crate::ui::context_menu::Asked::ByKey(rect.left_bottom() + Vec2::new(indent, 0.0))),
        actions,
    );

    // The icon column expands: the icon *is* the folder's disclosure control,
    // and which half of the row was hit is a position, not a chord — so it is
    // decided here and nowhere else. Everything that *is* a chord comes out of
    // `mousemap-tree.json` below, which is why walking the tree with the
    // pointer can be rebound without touching this file.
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
        if let Some(command) = state.keymaps.get(crate::keymap::Layer::Tree).click(modifiers, button, count) {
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
    row: &crate::state::filetree::Row,
    selected: bool,
) -> Vec<std::path::PathBuf> {
    match selected {
        true => state.tree().targets(),
        false => vec![row.entry.path.clone()],
    }
}

/// Rows in the pointer's hand: what would be dropped, and what is drawn while
/// it is being carried.
///
/// The drop is paths, because that is all the window they land in needs: a
/// folder joins its sidebar and a file opens in it, and neither is anything to
/// do with the row that was grabbed — which may have been scrolled away, or
/// closed, by the time the pointer lets go.
///
/// What is *drawn* is settled when the gesture starts and never asked again for
/// the same reason: the rows it was taken from can scroll off, collapse or be
/// renamed under it, and the thing in the hand does not change because the list
/// behind it did.
#[derive(Clone, PartialEq)]
struct Carry {
    paths: Vec<std::path::PathBuf>,
    /// The rows to draw, gathered — see `held_rows`.
    held: Vec<Held>,
    /// How many rows the gesture actually took, which is what the block says
    /// when it is holding more than it can draw.
    count: usize,
    /// Where on the row the pointer took hold of it, so the block rides under
    /// the hand rather than snapping its corner to the pointer.
    grab: Vec2,
    /// How wide that row was, for once the block has left the list and has no
    /// lane to be as wide as.
    width: f32,
}

/// What a drag starting on a row takes hold of. One function for both places a
/// drag can begin — a row in the list, and the same row pinned above it — so
/// the two cannot pick up different things.
fn take(
    state: &crate::state::AppState,
    rows: &crate::state::filetree::Rows,
    row: &crate::state::filetree::Row,
    selected: bool,
    at: egui::Pos2,
    rect: egui::Rect,
) -> Carry {
    let paths = carried_paths(state, row, selected);
    Carry {
        held: held_rows(rows, &paths),
        count: paths.len(),
        paths,
        grab: at - rect.min,
        width: rect.width(),
    }
}

/// One row of what is being carried, as much of it as drawing it needs. Owned:
/// it outlives the frame it was picked up on, and the row it came from does
/// not.
#[derive(Clone, PartialEq)]
struct Held {
    mark: Mark,
    name: String,
}

/// How many rows a carried block draws before it starts counting instead.
/// Enough to see that it is several and which several; a selection of two
/// hundred files is two hundred paths to drop and four rows to draw.
const HELD_ROWS: usize = 3;

/// The rows a drag has hold of, as the block drawn under the pointer.
///
/// *Gathered*: a selection is scattered down the list — three files in one
/// folder, one in another, the tree they hang in between them — and what is in
/// the hand is those four rows and nothing that was left behind. So they are
/// taken in the order the list has them and drawn one under the next, flush and
/// at no depth: a small stack of names, which is what was picked up.
///
/// Bounded by `HELD_ROWS` and by the list already built for this frame, so the
/// cost is the same whether one row was taken or the whole project. A path the
/// list does not have — inside a folder that has since closed — is simply not
/// drawn; the count still knows it is there.
fn held_rows(rows: &crate::state::filetree::Rows, paths: &[std::path::PathBuf]) -> Vec<Held> {
    let mut wanted: std::collections::HashSet<&std::path::Path> =
        paths.iter().map(|p| p.as_path()).collect();
    let mut held = Vec::new();
    for row in rows.iter() {
        if held.len() == HELD_ROWS {
            break;
        }
        // Taken out as it is found, so a folder that is in the list twice —
        // promoted out of a root that is still open — is one thing in the hand.
        if wanted.remove(row.entry.path.as_path()) {
            held.push(Held {
                mark: Mark::of(&row.entry, row.expanded, false),
                name: row.entry.name.clone(),
            });
        }
    }
    held
}

/// How many lines the carried block is: the rows themselves, and one more for
/// the ones there was no room to draw. Asked before the block is drawn as well
/// as while drawing it — how tall it is is how tall its ghost window is.
fn carried_lines(carry: &Carry) -> usize {
    let extra = carry.count.saturating_sub(carry.held.len());
    carry.held.len() + usize::from(extra > 0)
}

/// What the pointer is holding, drawn where the pointer is.
///
/// The painter is whichever one the pointer has earned — this window's carried
/// layer, above everything and clipped to nothing, or the ghost window's, past
/// the edge of it — so this only says what the block looks like, in the
/// rectangle it is given. `ui::carried` is where the two are chosen between.
fn paint_carried(
    painter: &egui::Painter,
    block: egui::Rect,
    row_h: f32,
    carry: &Carry,
    metrics: &crate::user::theme::Metrics,
    theme: &crate::ui::theme::Theme,
) {
    let extra = carry.count.saturating_sub(carry.held.len());
    let lines = carried_lines(carry);
    if lines == 0 {
        return;
    }
    let top_left = block.min;
    // One plate under the whole stack rather than one per row: they are being
    // carried as a single thing, and a gap between them would say they are
    // still in a list.
    painter.rect_filled(
        block,
        metrics.rounding(metrics.row_rounding),
        theme.chrome_active,
    );
    let indent = metrics.row_padding.left;
    let offset = name_offset(metrics);
    let line = |n: usize| {
        top_left + Vec2::new(0.0, row_h * (n as f32 + 0.5))
    };
    for (n, one) in carry.held.iter().enumerate() {
        one.mark.paint(
            painter,
            line(n) + Vec2::new(indent + offset * 0.5, 0.0),
            metrics.icon_size,
            theme.text_dim,
            theme.text,
            theme.chrome_active,
        );
        ink::caption(
            painter,
            line(n) + Vec2::new(indent + offset + metrics.row_icon_gap, 0.0),
            egui::Align::Min,
            &one.name,
            &egui::FontId::proportional(metrics.ui_font_size),
            theme.text,
        );
    }
    // The rest, as a number. On the name's own column, so it reads as one more
    // line of the stack and not as a label stuck to it.
    if extra > 0 {
        ink::caption(
            painter,
            line(lines - 1) + Vec2::new(indent + offset + metrics.row_icon_gap, 0.0),
            egui::Align::Min,
            format!("and {extra} more"),
            &egui::FontId::proportional(metrics.ui_font_size),
            theme.text_dim,
        );
    }
}

/// An empty sidebar: what it is for, and the ways to put a folder in it, one
/// block in the middle of the space there is.
fn nothing_open(state: &AppState, ui: &mut egui::Ui) -> Vec<Action> {
    let theme = state.theme();
    let metrics = &theme.metrics;
    let size = state.ui_font_size();
    let space = ui.available_rect_before_wrap();
    let centered = |text: &str, size: f32, color: Color32| {
        let mut job = egui::text::LayoutJob::simple(text.to_string(), egui::FontId::proportional(size), color, space.width());
        job.halign = egui::Align::Center;
        ui.painter().layout_job(job)
    };
    let icon = centered(crate::ui::icon::FOLDER_OPEN, metrics.icon_size * 2.5, theme.text_dim);
    let title = centered("No folder open", size, theme.text);
    let hint = centered("Open one, or drop it here", state.note_font_size().min(size), theme.text_dim);
    let mut ways = vec![(Command::OpenFolder, "Open Folder…")];
    if !state.folders.is_empty() {
        ways.push((Command::RecentFolders, "Recent Folders…"));
    }
    let gap = metrics.dialog_gap;
    let near = gap * 0.5;
    let button = egui::vec2((metrics.dialog_button_width * 2.0).min(space.width()), title.size().y + 2.0 * near.max(metrics.button_padding.vertical() * 0.5));
    let height = icon.size().y
        + near
        + title.size().y
        + near * 0.5
        + hint.size().y
        + gap
        + ways.len() as f32 * (button.y + near)
        - near;

    let middle = space.center().x;
    let mut y = space.top() + ((space.height() - height) * 0.5).max(0.0);
    for (galley, after) in [(icon, near), (title, near * 0.5), (hint, gap)] {
        let tall = galley.size().y;
        ui.painter().galley(egui::pos2(middle, y), galley, theme.text);
        y += tall + after;
    }
    let mut actions = Vec::new();
    for (nth, (command, caption)) in ways.into_iter().enumerate() {
        let rect = egui::Rect::from_min_size(egui::pos2(middle - button.x * 0.5, y), button);
        let mut look = egui::Button::new(egui::RichText::new(caption).size(size).color(theme.text));
        if nth == 0 {
            look = look.stroke(egui::Stroke::new(1.0, theme.accent));
        }
        if ui.put(rect, look).clicked() {
            actions.extend(command.to_action(state));
        }
        y += button.y + near;
    }
    actions
}

/// Where a drag out of the tree would land if the pointer let go of it now.
///
/// One question with one answer, because three things read it and they must not
/// disagree: what the carried block lines up with, whether a root is being
/// reordered, and what the drop does. A block that snapped into the list's
/// column and then opened a window would be the pointer promising one thing and
/// the release doing another.
#[derive(Clone, Copy, PartialEq)]
enum Landing {
    /// On the rows themselves. A root is being put between two others; anything
    /// else is only passing over the list it came out of, and letting go there
    /// does nothing at all.
    Rows,
    /// The sidebar, off the rows — the blank under the last one. The one place
    /// in the tree that is not already about some file, so it is where a row can
    /// be dropped *into* the tree: a folder becomes a root, a file opens here.
    Blank,
    /// Somewhere else in this window: the tabs, the document, the status line.
    /// Out of the tree, and the window under the pointer is the one that already
    /// has these paths — so what is being asked for is another one.
    Window,
    /// Off this window entirely, where only another window or the desktop can
    /// answer, and neither of them this frame.
    Away,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_located_row_blinks_softly_and_then_stops() {
        assert_eq!(blink(0.0), Some(0.0), "it starts from the row as it was");
        let glows: Vec<f32> = (0..).map_while(|frame| blink(frame as f64 / 60.0)).collect();
        assert!(glows.windows(2).all(|pair| (pair[1] - pair[0]).abs() < 0.1), "no jump between frames");
        let peaks = glows.windows(3).filter(|w| w[1] > 0.9 && w[0] < w[1] && w[1] >= w[2]).count();
        assert!(peaks > 1, "one swell is not a blink");
        assert!(glows.last().is_some_and(|glow| *glow < 0.1), "and ends as the row was");
    }

    /// An empty sidebar is one block in the middle of it, whole at any width it
    /// can be dragged to, and offers the recent folders once there are some.
    #[test]
    fn an_empty_sidebar_is_centered_and_fits() {
        fn texts(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::Shape::Text(text) => out.push((text.galley.text().to_string(), text.visual_bounding_rect())),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| texts(shape, out)),
                _ => {}
            }
        }
        for (width, height, recent) in [(140.0, 700.0, true), (260.0, 700.0, false), (800.0, 400.0, true)] {
            let mut state = AppState::default();
            if recent {
                state.folders = vec!["/somewhere".into()];
            }
            let ctx = egui::Context::default();
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, height));
            let draw = || {
                let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
                crate::testing::frame(&ctx, input, |ui| {
                    nothing_open(&state, ui);
                })
            };
            draw();
            let mut found = Vec::new();
            draw().shapes.iter().for_each(|clipped| texts(&clipped.shape, &mut found));
            assert_eq!(found.len(), if recent { 5 } else { 4 }, "{found:?}");
            let block = found.iter().fold(egui::Rect::NOTHING, |all, (_, rect)| all.union(*rect));
            for (text, rect) in &found {
                assert!((rect.center().x - width * 0.5).abs() < 2.0, "{text:?} at {rect:?} of {width}");
                assert!(rect.left() >= 0.0 && rect.right() <= width, "{text:?} at {rect:?} of {width}");
            }
            for pair in found.windows(2) {
                assert!(pair[0].1.bottom() <= pair[1].1.top() + 1.0, "{pair:?}");
            }
            assert!((block.center().y - height * 0.5).abs() < 12.0, "{block:?} of {height}");
        }
    }

    /// Ten rows of 20 in a list 100 tall: five rows fit at a time.
    fn list(sticky: bool) -> Viewport {
        Viewport { pitch: 20.0, row_h: 20.0, seen: 100.0, sticky }
    }

    /// Ten rows of 20 with 4 points of gap between them: the case a list of
    /// rows 20 apart cannot show, where a boundary is not a multiple of the
    /// row and half the arithmetic below has something to round.
    fn spaced() -> Viewport {
        Viewport { pitch: 24.0, row_h: 20.0, seen: 100.0, sticky: true }
    }

    /// The list rests on a row: the nearest place one begins.
    #[test]
    fn the_list_comes_to_rest_where_a_row_begins() {
        let view = spaced();
        assert_eq!(view.on_a_row(0.0), 0.0);
        assert_eq!(view.on_a_row(10.0), 0.0);
        assert_eq!(view.on_a_row(13.0), 24.0);
        assert_eq!(view.on_a_row(216.0), 216.0);
    }

    /// And a follow answers there too, whichever edge it came to the row from:
    /// an answer between two rows would be pulled onto one a moment later, so
    /// the row would arrive and then move again.
    #[test]
    fn a_follow_answers_where_a_row_begins() {
        let view = spaced();
        // From above: row 9 sits at 216 and has to clear a list 100 tall, so
        // the list has to be past 136 — and 144 is the boundary that clears
        // it. Never rounded the other way: 120 would leave the row cut off.
        assert_eq!(view.offset_for(Ask::Show, 0.0, 9, 0), 144.0);
        // From below, with two pinned folders to come out from under: the
        // list may not pass 168, which is where it stops.
        assert_eq!(view.offset_for(Ask::Show, 500.0, 9, 2), 168.0);
        // And the middle a locate wants is the nearest row to it.
        assert_eq!(view.offset_for(Ask::Locate, 0.0, 9, 0), 168.0);
    }

    /// A locate puts the row in the middle, because the user has lost it and
    /// the middle is where the eye goes — clamped at the top, where there is
    /// no list above the row to show.
    #[test]
    fn a_locate_centres_the_row() {
        let view = list(true);
        // Row 10 sits at y=200; the middle of a 100-tall list is 40 above it.
        assert_eq!(view.offset_for(Ask::Locate, 0.0, 10, 0), 160.0);
        // And the first rows cannot be centred, so they sit where they are.
        assert_eq!(view.offset_for(Ask::Locate, 0.0, 1, 0), 0.0);
        // Where the list is now says nothing: a locate is not a nudge.
        assert_eq!(view.offset_for(Ask::Locate, 500.0, 10, 0), 160.0);
    }

    /// The keyboard moves the list as little as it can. A row already on
    /// screen leaves it exactly where it was — otherwise arrowing down a long
    /// list would jump the list under the hand at every row.
    #[test]
    fn showing_a_row_already_on_screen_moves_nothing() {
        let view = list(false);
        // Scrolled to row 10, showing rows 10..15. Rows 11 and 14 are there.
        assert_eq!(view.offset_for(Ask::Show, 200.0, 11, 0), 200.0);
        assert_eq!(view.offset_for(Ask::Show, 200.0, 14, 0), 200.0);
    }

    /// And when it has to move, it moves to the edge the row went past and no
    /// further.
    #[test]
    fn showing_a_row_off_screen_moves_to_the_edge() {
        let view = list(false);
        // One past the bottom: the list moves down by exactly one row.
        assert_eq!(view.offset_for(Ask::Show, 200.0, 15, 0), 220.0);
        // One above the top: up by exactly one row.
        assert_eq!(view.offset_for(Ask::Show, 200.0, 9, 0), 180.0);
        // Far away: the row lands on the edge it came in from, not in the
        // middle — a jump the user did not ask for is a place to be lost in.
        assert_eq!(view.offset_for(Ask::Show, 200.0, 40, 0), 720.0);
        assert_eq!(view.offset_for(Ask::Show, 200.0, 0, 0), 0.0);
    }

    /// The pinned folders stand at the top of the list, so a row scrolled to
    /// the very top lands behind them. The edge it measures against is under
    /// the stack: as many rows down as the row is deep.
    #[test]
    fn a_row_arrives_under_the_pinned_folders_not_behind_them() {
        let view = list(true);
        // Row 9 at depth 3: three pinned folders above it, so it has to sit
        // 60 points down — the list scrolls to 120 rather than to 180.
        assert_eq!(view.offset_for(Ask::Show, 200.0, 9, 3), 120.0);
        // A root has nothing pinned above it and goes to the top edge itself.
        assert_eq!(view.offset_for(Ask::Show, 200.0, 9, 0), 180.0);
        // With the parents unpinned there is no stack to clear, however deep.
        assert_eq!(list(false).offset_for(Ask::Show, 200.0, 9, 3), 180.0);
        // A stack taller than the list cannot be cleared, and the row must not
        // push itself off the bottom trying: it stops with one row's worth of
        // list left to stand in.
        assert_eq!(view.offset_for(Ask::Show, 400.0, 9, 20), 100.0);
        // Coming from below is the bottom edge as before — the stack is above.
        assert_eq!(view.offset_for(Ask::Show, 0.0, 9, 3), 100.0);
    }

    /// Ctrl+click (⌘ on a Mac) picks one more row and a drag with it held picks
    /// none, pressed before the drag or during it.
    #[test]
    fn dragging_with_ctrl_held_leaves_the_selection_alone() {
        use crate::state::action::Action;
        use egui::{Event, Modifiers, PointerButton, Pos2, Rect, pos2, vec2};
        let (w, _rx) = crate::workers::Workers::new();
        let ctrl = Modifiers { ctrl: cfg!(not(target_os = "macos")), mac_cmd: cfg!(target_os = "macos"), command: true, ..Default::default() };
        for (held, dragged) in [(ctrl, false), (ctrl, true), (Modifiers::NONE, true)] {
            let mut state = crate::state::AppState::default();
            let root = std::path::PathBuf::from("/dragged");
            state.apply(Action::ShowTreeRoot { path: root.clone(), window: None, reveal: None }, &w);
            let entries = ["a.rs", "b.rs"].map(|name| std::sync::Arc::new(crate::state::filetree::FsEntry {
                path: root.join(name),
                name: name.into(),
                is_dir: false,
                is_link: false,
            }));
            let listing = crate::state::filetree::DirListing { entries: entries.to_vec(), ..Default::default() };
            state.apply(Action::DirListed { path: root.clone(), listing }, &w);
            let ctx = egui::Context::default();
            crate::ui::icon::install(&ctx, &Default::default(), &[]);
            let clock = std::cell::Cell::new(0.0);
            let frame = |state: &mut crate::state::AppState, events: Vec<Event>| {
                clock.set(clock.get() + 0.1);
                state.sync_tree_rows();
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
            let at = |name: &str| shown.iter().find(|(text, _)| text == name).unwrap_or_else(|| panic!("no {name}: {shown:?}")).1;
            let button = |pos: Pos2, pressed: bool, modifiers: Modifiers| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers };
            for pressed in [true, false] {
                frame(&mut state, vec![Event::PointerMoved(at("a.rs")), button(at("a.rs"), pressed, Modifiers::NONE)]);
            }
            frame(&mut state, vec![]);
            assert_eq!(state.tree().targets(), [root.join("a.rs")]);

            frame(&mut state, vec![Event::ModifiersChanged(held), Event::PointerMoved(at("b.rs")), button(at("b.rs"), true, held)]);
            let mut end = at("b.rs");
            if dragged {
                frame(&mut state, vec![Event::PointerMoved(end + vec2(30.0, 0.0)), Event::ModifiersChanged(if cfg!(target_os = "macos") { Modifiers::ALT } else { ctrl })]);
                end = pos2(-50.0, end.y);
                frame(&mut state, vec![Event::PointerMoved(end)]);
                #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                assert!(ctx.data(|d| d.get_temp::<crate::ui::Ghost>(crate::ui::ghost_id())).is_some_and(|ghost| ghost.hand_over));
            }
            frame(&mut state, vec![button(end, false, ctrl)]);
            frame(&mut state, vec![]);
            let picked = state.tree().targets();
            match dragged {
                true => assert_eq!(picked, [root.join("a.rs")], "the drag changed the selection"),
                false => assert_eq!(picked, [root.join("a.rs"), root.join("b.rs")], "Ctrl+click no longer adds"),
            }
        }
    }

    /// The button over the rows opens a menu that puts them in another order, and
    /// a file with changes wears the dot of its tab.
    #[test]
    fn the_button_over_the_rows_says_their_order() {
        use crate::state::action::Action;
        use egui::{Event, Modifiers, PointerButton, Pos2, Rect, vec2};
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = crate::state::AppState::default();
        state.menus.order = crate::user::menus::parse(MenuId::Order.default_json(), "test", &mut Vec::new()).unwrap();
        let root = std::path::PathBuf::from("/ordered");
        state.apply(Action::ShowTreeRoot { path: root.clone(), window: None, reveal: None }, &w);
        let entry = crate::state::filetree::FsEntry { path: root.join("a.rs"), name: "a.rs".into(), is_dir: false, is_link: false };
        let listing = crate::state::filetree::DirListing { entries: vec![std::sync::Arc::new(entry)], ..Default::default() };
        state.apply(Action::DirListed { path: root.clone(), listing }, &w);
        state.apply(Action::FileLoaded { path: root.join("a.rs"), text: "text".into(), disk: None }, &w);
        let ctx = egui::Context::default();
        crate::ui::icon::install(&ctx, &Default::default(), &[]);
        let clock = std::cell::Cell::new(0.0);
        let frame = |state: &mut crate::state::AppState, events: Vec<Event>| {
            clock.set(clock.get() + 0.1);
            state.sync_tree_rows();
            let raw = egui::RawInput { time: Some(clock.get()), screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 600.0))), events, ..Default::default() };
            let mut actions = Vec::new();
            let out = crate::testing::frame(&ctx, raw, |ui| actions.extend(crate::ui::render(state, ui)));
            for action in actions {
                state.apply(action, &w);
            }
            out.shapes.into_iter().map(|shape| shape.shape).collect::<Vec<_>>()
        };
        let at = |shapes: &[egui::Shape], name: &str| {
            shapes.iter().find_map(|shape| match shape {
                egui::Shape::Text(text) if text.galley.text() == name => Some(text.pos + text.galley.size() * 0.5),
                _ => None,
            })
        };
        let dots = |state: &crate::state::AppState, shapes: &[egui::Shape]| {
            let row = at(shapes, "a.rs").unwrap();
            shapes.iter().filter(|shape| matches!(shape, egui::Shape::Circle(dot) if dot.fill == state.theme().accent && (dot.center - row).length() < 60.0)).count()
        };
        frame(&mut state, vec![]);
        let shapes = frame(&mut state, vec![]);
        assert_eq!(dots(&state, &shapes), 0);
        let view = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab: view, op: crate::state::tab::EditOp::Insert("x".into()) }, &w);
        let shapes = frame(&mut state, vec![]);
        assert!(dots(&state, &shapes) > 0);

        let click = |state: &mut crate::state::AppState, pos: Pos2| {
            for pressed in [true, false] {
                frame(state, vec![Event::PointerMoved(pos), Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }]);
            }
            frame(state, vec![]);
            frame(state, vec![])
        };
        let button = at(&shapes, crate::ui::icon::SORT).expect("the button");
        let shapes = click(&mut state, button);
        let row = at(&shapes, "By Extension").expect("the menu");
        click(&mut state, row);
        assert_eq!(state.settings().tree_order, crate::user::settings::TreeOrder::Extension);
        assert_eq!(state.tree().targets(), Vec::<std::path::PathBuf>::new(), "the row under the button was not clicked");
    }
}
