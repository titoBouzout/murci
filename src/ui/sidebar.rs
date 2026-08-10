use crate::state::action::{Action, Side};
use crate::state::AppState;

use super::Ctx;

/// How narrow and how wide the sidebar may be — the same range the stored
/// width is clamped to, so a fit and a drag cannot disagree about the limits.
const WIDTH_RANGE: egui::Rangef = egui::Rangef { min: 140.0, max: 800.0 };

/// Whether the editor draws the window's buttons at all.
///
/// It draws them because there is no title bar to carry them: `window_decorations`
/// off means the tab strip *is* the title bar, and a title bar has a close
/// cross. Turn the decorations on and the desktop draws its own set, in its own
/// corner, in the shape the rest of the desktop uses — and ours would be a
/// second minimize, maximize and close a few points below the real ones, doing
/// the same three things.
pub fn window_buttons_shown(state: &AppState) -> bool {
    !state.settings().window_decorations
}

/// Whether the sidebar is the one that draws the window's buttons — minimize,
/// maximize, and the close cross.
///
/// With no title bar, they belong in the window's top-right corner — and the
/// sidebar takes the full height of the window, so when it is showing on the
/// right that corner is the sidebar's row of icons, not the tab bar's end. The
/// tab bar asks this and leaves them out when the answer is yes, so there is
/// exactly one set of them and they do not move when the sidebar flips: the
/// corner is the corner either way, and the three travel together because they
/// are one group, not three buttons that happen to be next to each other.
pub fn owns_window_buttons(state: &AppState) -> bool {
    window_buttons_shown(state)
        && state.settings().sidebar_visible
        && state.settings().sidebar_side == Side::Right
}

/// The three window buttons, drawn right to left into whichever strip is
/// standing in the window's corner.
///
/// One function for both callers, so the pair that follows the cross about
/// cannot be added to one strip and forgotten in the other. Which way the
/// middle one reads — fill the screen, or put the window back — is the *window
/// manager's* answer, read from the viewport each frame rather than remembered
/// here: the user can maximize a window by double-clicking its edge, and an
/// icon of ours saying otherwise would be a lie about what pressing it does.
pub fn window_buttons(state: &AppState, ui: &mut egui::Ui) -> Vec<Action> {
    let mut actions = Vec::new();
    let id = state.win().id;
    if super::button::icon(state, ui, super::icon::CLOSE, "Close window", false).clicked() {
        actions.push(Action::CloseWindow(id));
    }
    let maximized = ui.ctx().input(|i| i.viewport().maximized).unwrap_or(false);
    let (icon, tip) = match maximized {
        true => (super::icon::RESTORE, "Restore window"),
        false => (super::icon::MAXIMIZE, "Maximize window"),
    };
    if super::button::icon(state, ui, icon, tip, false).clicked() {
        actions.push(Action::MaximizeWindow(id));
    }
    if super::button::icon(state, ui, super::icon::MINIMIZE, "Minimize window", false).clicked() {
        actions.push(Action::MinimizeWindow(id));
    }
    actions
}

/// The sidebar host. Flipping sides is a state read, not a rebuild: the panel
/// list and the active panel are identical either way.
pub fn ui(state: &AppState, ui: &mut egui::Ui) -> Vec<Action> {
    let mut actions = Vec::new();
    if !state.settings().sidebar_visible {
        return actions;
    }

    let id = egui::Id::new(("sidebar", state.win().id.0));
    let panel = match state.settings().sidebar_side {
        Side::Left => egui::Panel::left(id),
        Side::Right => egui::Panel::right(id),
    };

    let response = panel
        // No rule down its edge, ever. The sidebar has a colour of its own —
        // that is what divides it from the document, and a hairline on top of a
        // shade change is a second answer to a question already answered. Not
        // on hover and not while dragging either: the pointer turning into a
        // resize cursor is the whole hint, and a line lighting up under it says
        // the same thing a second time, in the one place where a stray rule is
        // most visible.
        //
        // Which is why the resize is ours (below) and not egui's: egui's handle
        // is inseparable from that line — hovering or dragging it paints the
        // edge in the widget stroke, and `show_separator_line` only silences the
        // idle case. So the panel is `resizable(false)` and its width is stated
        // exactly, which also means egui keeps no size of its own that could
        // fall out of step with `sidebar_width`: state is the width, full stop.
        .resizable(false)
        .show_separator_line(false)
        .exact_size(
            state
                .metrics()
                .sidebar_width
                .clamp(WIDTH_RANGE.min, WIDTH_RANGE.max),
        )
        .frame(
            egui::Frame::NONE
                // Its own colour, under the document's, for the reason the tab
                // bar has one: the sidebar is not part of the text, and a panel
                // painted in the same shade as the editor beside it reads as a
                // continuation of the page rather than as the frame around it.
                .fill(state.theme().sidebar)
                .inner_margin(state.theme().metrics.sidebar_padding),
        )
        .show(ui, |ui| {
            // The strip across the top, and *only* when this sidebar is the
            // thing standing in the window's corner: it holds the corner group
            // — the folder list and the window's three buttons — and nothing
            // else. With the sidebar on the left that corner is the tab bar's,
            // the group is drawn there, and there is nothing left for a strip
            // to hold: a band of blank chrome above the tree, spending a row of
            // every window on saying nothing, is exactly what this leaves out.
            //
            // No panel switcher here either. Which panel is showing is a
            // question asked rarely and answered by name — "Files", "Search" in
            // the palette, or the chord — not something worth a permanent pair
            // of icons in every window.
            //
            // The blank of the strip drags the window, exactly as the blank of
            // the tab bar does: with no title bar, every band of chrome that is
            // not a control is one. Claimed *before* the buttons are drawn,
            // over the band they are about to fill: a later widget wins the
            // pointer, so every icon in the row still gets its own clicks and
            // only the gaps between them are left for the drag.
            if owns_window_buttons(state) {
                let band = ui.available_rect_before_wrap();
                // In the tab bar's colour, not the sidebar's, and exactly as
                // tall as the tab bar beside it: this strip and that bar are
                // one band across the top of the window — the same height, the
                // same buttons' line, the same hairline under them — and a
                // corner painted in the sidebar's shade breaks it in two at
                // the sidebar's edge for no reason the user can name. So the
                // colour follows what the strip *is*, which is the top of the
                // window, rather than which panel happens to be drawing it.
                //
                // Out to the panel's own edges, past `sidebar_padding`, which
                // means past this `Ui`'s rect: `with_clip_rect` sets the clip
                // to the band rather than narrowing the one the frame left.
                let metrics = &state.theme().metrics;
                let pad = metrics.sidebar_padding;
                let top = egui::Rect::from_min_size(
                    band.min - egui::vec2(pad.left, pad.top),
                    egui::vec2(band.width() + pad.left + pad.right, metrics.tabbar_height),
                );
                let painter = ui.painter().with_clip_rect(top);
                painter.rect_filled(top, 0.0, state.theme().tabbar);
                // Nothing under it: the band is closed off by its own colour
                // against the panel below, the same way the tab bar is against
                // the document, and a hairline here would be the one the tab
                // bar no longer draws, left running across half the window.
                // The strip is what is left of the band once the sidebar's own
                // top padding is paid — never less than a button — and it is
                // said outright rather than left to `ui.horizontal`, which
                // sizes a row to egui's `interact_size`: 18 points, where an
                // icon button is 24. Claiming the whole band is also what
                // keeps the tree below it: a row only as tall as a button
                // leaves the last points of the band for the first file, which
                // would then be painted on the band's own colour rather than
                // below it.
                let height = (metrics.tabbar_height - pad.top).max(metrics.icon_button);
                let grip = ui.interact(
                    egui::Rect::from_min_size(band.min, egui::vec2(band.width(), height)),
                    ui.id().with("sidebar_grip"),
                    egui::Sense::click_and_drag(),
                );
                if grip.drag_started() {
                    actions.push(Action::DragWindow(state.win().id));
                    crate::ui::handed_over_drag(ui.ctx());
                }
                // And double-clicking it maximizes, exactly as the blank of the
                // tab bar does: the two are one band across the top of the
                // window, and a gesture that works on one half of a title bar
                // and not the other is a title bar the user has to remember the
                // shape of.
                if grip.double_clicked() {
                    actions.extend(crate::keymap::Command::MaximizeWindow.to_action(state));
                }
                let row = egui::vec2(ui.available_width(), height);
                ui.allocate_ui_with_layout(
                    row,
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        // First in a right-to-left row is the rightmost: the
                        // window's corner, which is where the cross and the two
                        // beside it live, with the folders button ahead of them
                        // — the same order the tab bar's end has.
                        actions.extend(window_buttons(state, ui));
                        super::button::icon_menu(
                            state,
                            ui,
                            super::icon::FOLDERS,
                            "Folders",
                            |ui| actions.extend(folders_menu(state, ui)),
                        );
                        // No button for which edge the sidebar sits on. It is
                        // decided once and then not thought about again, so a
                        // button for it spends a corner of every window on a
                        // question nobody is asking — `sidebar_side` in the
                        // settings answers it, and "Sidebar Left"/"Sidebar
                        // Right" are in the palette for the once it changes.
                    },
                );
                // No separator: the band ends where its colour ends, and a line
                // here was a second edge a few points below that one with a
                // strip of blank between them, which is what made the sidebar
                // on the right start lower than the one on the left. What
                // follows the band is the panel's own top padding, so the first
                // row stands off it by exactly what it stands off the top edge
                // with the sidebar on the other side.
                //
                // Less the spacing egui puts between two things anyway, or the
                // padding would be paid twice and the gap would be the thing
                // this is fixing, smaller.
                ui.add_space((pad.top - ui.spacing().item_spacing.y).max(0.0));
            }

            // Claiming the width, still: a panel reports the width of what is
            // *in* it, and a sidebar showing a short file name would otherwise
            // shrink to it and overwrite the width the user dragged.
            ui.set_min_width(ui.available_width());

            let cx = Ctx {
                state,
                tab: state.active_tab_id(),
                is_active_tab: false,
            };
            if let Some(panel) = state.panels.iter().find(|p| p.id() == state.settings().panel) {
                actions.extend(panel.ui(&cx, ui));
            }
        });

    // The resize handle: a strip of pointer straddling the sidebar's inner
    // edge, drawing nothing. Interacted after the panel's contents so a scroll
    // area ending at the edge cannot eat the drag — the same order egui puts its
    // own in, and the same grab radius, so the edge is no harder to catch than
    // any other panel's.
    //
    // Nothing writes the rendered width back: with `exact_size` the panel is
    // whatever state says, and the only thing that can make the two differ is a
    // window too narrow to fit it, where egui shows what it can. Taking that as
    // a resize would have the sidebar quietly keep the narrower width once the
    // window grew again — a size the user never dragged.
    let outer = response.response.rect;
    let (fixed, sign) = match state.settings().sidebar_side {
        // The edge that does not move under a drag, and which way the width
        // grows from it.
        Side::Left => (outer.min.x, 1.0),
        Side::Right => (outer.max.x, -1.0),
    };
    let edge = fixed + sign * outer.width();
    let grab = ui.style().interaction.resize_grab_radius_side;
    let handle = ui.interact(
        egui::Rect::from_x_y_ranges(egui::Rangef::new(edge - grab, edge + grab), outer.y_range()),
        id.with("__resize"),
        egui::Sense::click_and_drag(),
    );
    if handle.hovered() || handle.dragged() {
        // Which way it can still go, so the cursor is never an arrow pointing
        // at a direction the width is already at the end of.
        let width = state.metrics().sidebar_width;
        let (grow, shrink) = match state.settings().sidebar_side {
            Side::Left => (egui::CursorIcon::ResizeEast, egui::CursorIcon::ResizeWest),
            Side::Right => (egui::CursorIcon::ResizeWest, egui::CursorIcon::ResizeEast),
        };
        ui.ctx().set_cursor_icon(match width {
            w if w <= WIDTH_RANGE.min => grow,
            w if w >= WIDTH_RANGE.max => shrink,
            _ => egui::CursorIcon::ResizeHorizontal,
        });
    }

    // The user's drag is authoritative; write it back through an action so the
    // stored width and the rendered width can never disagree.
    if handle.dragged()
        && let Some(pointer) = handle.interact_pointer_pos()
    {
        let width = (sign * (pointer.x - fixed)).clamp(WIDTH_RANGE.min, WIDTH_RANGE.max);
        if (width - state.metrics().sidebar_width).abs() > 0.5 {
            actions.push(Action::SetSidebarWidth(width));
        }
    }

    // Double-clicking the edge fits the sidebar to its content: the narrowest
    // it can be with no name cropped.
    if handle.double_clicked() {
        let cx = Ctx {
            state,
            tab: state.active_tab_id(),
            is_active_tab: false,
        };
        let fit = state
            .panels
            .iter()
            .find(|p| p.id() == state.settings().panel)
            .and_then(|p| p.preferred_width(&cx, ui.ctx()))
            .map(|w| w.clamp(WIDTH_RANGE.min, WIDTH_RANGE.max));
        if let Some(fit) = fit {
            actions.push(Action::SetSidebarWidth(fit));
        }
    }

    actions
}

/// The folder list, as a menu: every root this editor has ever been opened on.
///
/// Built from `state.folders`, which is `folders.json` — so the menu is the
/// file, and editing the file is how you curate the menu. Every row resolves a
/// `Command` like any other menu entry: a folder that is already in the sidebar
/// resolves to nothing, and clicking it does nothing — but it is drawn as the
/// plain menu item it is. This list is the places you work, not a set of
/// offers some of which are off: greying half of it says "unavailable" about
/// folders that are perfectly available, they are simply already here.
///
/// Bounded by the list, and drawn only while the menu is open — nothing here
/// runs on a frame where it is not.
pub fn folders_menu(state: &AppState, ui: &mut egui::Ui) -> Vec<Action> {
    use crate::keymap::command::{Command, Target};

    let mut actions = Vec::new();
    // Resolved on click, never per frame: `promote` asks the filesystem whether
    // the target is a directory, and a menu that stats every folder it lists on
    // every frame it is open is filesystem work on the UI thread. What a row
    // shows is decided from state alone.
    let mut entry = |ui: &mut egui::Ui, caption: &str, command: Command, target: Target| {
        if super::menu::item(state, ui, super::menu::Mark::None, caption).clicked() {
            ui.close();
            actions.extend(command.to_action_for(state, &target));
        }
    };

    super::menu::scrolled(state, ui, |ui| {
        entry(ui, "Load Folder…", Command::AddFolder, Target::None);
        entry(ui, "Edit Folders…", Command::EditFolders, Target::None);
        ui.separator();
        if state.folders.is_empty() {
            super::menu::note(state, ui, "No folders yet");
        }
        for folder in &state.folders {
            entry(
                ui,
                &folder.display().to_string(),
                // The same command the tree's "Add Folder to Sidebar" uses:
                // one name, one behaviour, wherever it is invoked from — and
                // it adds a root rather than replacing what is there.
                // Always a live row. Already in the sidebar means `Promote`
                // resolves to no action, so the click is a no-op — which is
                // the whole of "existing folders are not replaced".
                Command::Promote,
                Target::Paths(vec![folder.clone()]),
            );
        }
        ui.separator();
        entry(
            ui,
            "Clear Missing Folders",
            Command::ClearMissingFolders,
            Target::None,
        );
    });
    actions
}
