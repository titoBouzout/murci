use crate::panels::Panel;
use crate::state::action::{Action, Side};
use crate::state::AppState;
use crate::user::theme::SIDEBAR_WIDTH as WIDTH_RANGE;

use super::Ctx;

/// Whether the editor draws the window's buttons at all.
///
/// It draws them because there is no title bar to carry them: `window_decorations`
/// off means the tab strip *is* the title bar, and a title bar has a close
/// cross. Turn the decorations on and the desktop draws its own set, in its own
/// corner, in the shape the rest of the desktop uses — and ours would be a
/// second minimize, maximize and close a few points below the real ones, doing
/// the same three things.
///
/// Nor on a Mac, whose own are over the tab bar: see [`corner_room`].
pub fn window_buttons_shown(state: &AppState) -> bool {
    !state.settings().window_decorations && !cfg!(target_os = "macos")
}

/// How much of the top left corner a Mac's own buttons take, where they are over
/// what we draw. They go with the title bar of a window that fills the screen.
pub fn corner_room(state: &AppState, ctx: &egui::Context) -> f32 {
    let is_whole = ctx.input(|i| i.viewport().fullscreen).unwrap_or(false);
    match cfg!(target_os = "macos") && !state.settings().window_decorations && !is_whole {
        // As large as the system draws them, whatever our zoom is.
        true => 78.0 / ctx.zoom_factor(),
        false => 0.0,
    }
}

/// The sidebar host. Flipping sides is a state read, not a rebuild: what is in
/// it is identical either way.
pub fn ui(state: &AppState, ui: &mut egui::Ui) -> Vec<Action> {
    let mut actions = Vec::new();
    if !state.sidebar_visible() {
        return actions;
    }

    let id = egui::Id::unique(("sidebar", state.win().id.0));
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
            state.sidebar_width(),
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
            // No strip across the top, and no window buttons here. With the
            // sidebar on the right the tab bar runs the full width of the
            // window above it and its end *is* the corner — the folder list
            // and the window's three buttons, in the same place on screen as
            // when the sidebar is on the left, so they do not move when it is
            // flipped. What used to be here was a band of tab-bar-coloured
            // chrome standing in for the bar that was not reaching this far;
            // now the bar reaches, and the panel below it starts with its own
            // padding like the one on the other side.
            //
            // No panel switcher either, and nothing to switch between: the
            // sidebar is the file tree. Everything else the editor has to put
            // in front of somebody is a shelf over the tab it is about, where
            // the answer can be a document rather than a column of cropped
            // lines beside one.

            // Claiming the width, still: a panel reports the width of what is
            // *in* it, and a sidebar showing a short file name would otherwise
            // shrink to it and overwrite the width the user dragged.
            ui.set_min_width(ui.available_width());

            // The strip a Mac's buttons are on, which moves the window as they would.
            if state.settings().sidebar_side == Side::Left && corner_room(state, ui.ctx()) > 0.0 {
                let size = egui::vec2(ui.available_width(), state.theme().metrics.tabbar_height);
                let strip = ui.allocate_response(size, egui::Sense::click_and_drag());
                if strip.drag_started_by(egui::PointerButton::Primary) {
                    actions.push(Action::DragWindow(state.win().id));
                }
                if strip.double_clicked() {
                    actions.push(Action::MaximizeWindow(state.win().id));
                }
            }

            let cx = Ctx {
                state,
                tab: state.active_tab_id(),
                is_active_tab: false,
            };
            actions.extend(crate::panels::filetree::FileTreePanel.ui(&cx, ui));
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
        let width = state.sidebar_width();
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
        if (width - state.sidebar_width()).abs() > 0.5 {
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
        let fit = crate::panels::filetree::FileTreePanel
            .preferred_width(&cx, ui.ctx())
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
        let chord = state.keymaps.chord_for(&command, &target);
        if super::menu::item(state, ui, super::menu::Mark::None, caption, chord).clicked() {
            ui.close();
            actions.extend(command.to_action_for(state, &target));
        }
    };

    super::menu::scrolled(state, ui, |ui| {
        entry(ui, "Load Folder…", Command::AddFolder, Target::None);
        entry(ui, "Edit Folders…", Command::EditFolders, Target::None);
        ui.separator();
        if state.folders.is_empty() {
            super::menu::note(ui, "No folders yet");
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
