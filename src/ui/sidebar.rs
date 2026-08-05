use crate::state::action::{Action, Side};
use crate::state::AppState;

use super::Ctx;

/// How narrow and how wide the sidebar may be — the same range the stored
/// width is clamped to, so a fit and a drag cannot disagree about the limits.
const WIDTH_RANGE: egui::Rangef = egui::Rangef { min: 140.0, max: 800.0 };

/// Whether the sidebar is the one that draws the window's close cross.
///
/// With no title bar, the cross belongs in the window's top-right corner — and
/// the sidebar takes the full height of the window, so when it is showing on
/// the right that corner is the sidebar's row of icons, not the tab bar's end.
/// The tab bar asks this and leaves the cross out when the answer is yes, so
/// there is exactly one of them and it does not move when the sidebar flips.
pub fn owns_window_close(state: &AppState) -> bool {
    state.win().sidebar.visible && state.win().sidebar.side == Side::Right
}

/// The sidebar host. Flipping sides is a state read, not a rebuild: the panel
/// list and the active panel are identical either way.
pub fn ui(state: &AppState, ui: &mut egui::Ui) -> Vec<Action> {
    let mut actions = Vec::new();
    if !state.win().sidebar.visible {
        return actions;
    }

    let id = egui::Id::new(("sidebar", state.win().id.0));
    let panel = match state.win().sidebar.side {
        Side::Left => egui::Panel::left(id),
        Side::Right => egui::Panel::right(id),
    };

    let response = panel
        .resizable(true)
        .default_size(state.win().sidebar.width)
        .size_range(egui::Rangef::new(WIDTH_RANGE.min, WIDTH_RANGE.max))
        .frame(
            egui::Frame::NONE
                .fill(state.theme.chrome)
                .inner_margin(state.theme.metrics.sidebar_padding),
        )
        .show(ui, |ui| {
            // The strip across the top: which panel is showing, the folders
            // this editor knows, and which edge it sits on. Every one of them
            // is a command underneath — the buttons *resolve* commands, they
            // do not carry behaviour of their own — but the sidebar is a place
            // you point at, and the three things you do to the sidebar itself
            // belong where your hand already is rather than only behind a name
            // in the palette.
            // Every one of them is the same button — `ui::button::icon` — so
            // the row reads as a row. It used to be a `selectable_label`, a
            // `menu_button` and a `small_button` side by side, which is three
            // widgets' idea of how big an icon is in a strip eight points long.
            // The blank of this strip drags the window, exactly as the blank
            // of the tab bar does: with no title bar, every band of chrome
            // that is not a control is one, and the row of icons is the only
            // other one there is.
            //
            // Claimed *before* the buttons are drawn, over the band they are
            // about to fill: a later widget wins the pointer, so every icon in
            // the row still gets its own clicks and only the gaps between them
            // are left for the drag.
            let band = ui.available_rect_before_wrap();
            let grip = ui.interact(
                egui::Rect::from_min_size(
                    band.min,
                    egui::vec2(band.width(), state.theme.metrics.icon_button),
                ),
                ui.id().with("sidebar_grip"),
                egui::Sense::click_and_drag(),
            );
            if grip.drag_started() {
                actions.push(Action::DragWindow(state.win().id));
            }
            // The strip is exactly one button tall, and said so rather than
            // left to `ui.horizontal`, which sizes a row to egui's
            // `interact_size` — 18 points, where an icon button is 24. The
            // icons allocated left to right grew the row past it and the group
            // allocated right to left centred itself in what was left, so the
            // two ends of one strip sat on two different middles. One band, one
            // middle, and both ends land on it.
            let row = egui::vec2(ui.available_width(), state.theme.metrics.icon_button);
            ui.allocate_ui_with_layout(
                row,
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for panel in &state.panels {
                    let selected = state.win().sidebar.active == panel.id();
                    if super::button::icon(state, ui, panel.icon(), panel.title(), selected)
                        .clicked()
                    {
                        actions.push(Action::ActivatePanel(panel.id()));
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    // First in a right-to-left row is the rightmost: the
                    // window's corner, which is where the cross lives whenever
                    // this sidebar is the thing standing in it.
                    if owns_window_close(state)
                        && super::button::icon(
                            state,
                            ui,
                            super::icon::CLOSE,
                            "Close window",
                            false,
                        )
                        .clicked()
                    {
                        actions.push(Action::CloseWindow(state.win().id));
                    }
                    super::button::icon_menu(state, ui, super::icon::FOLDERS, "Folders", |ui| {
                        actions.extend(folders_menu(state, ui));
                    });
                    let flip = match state.win().sidebar.side {
                        Side::Left => (super::icon::CHEVRON_RIGHT, Side::Right, "Move sidebar right"),
                        Side::Right => (super::icon::CHEVRON_LEFT, Side::Left, "Move sidebar left"),
                    };
                    if super::button::icon(state, ui, flip.0, flip.2, false).clicked() {
                        actions.push(Action::SetSidebarSide(flip.1));
                    }
                });
            },
            );
            ui.separator();

            // Claiming the width, still: a panel reports the width of what is
            // *in* it, and a sidebar showing a short file name would otherwise
            // shrink to it and overwrite the width the user dragged.
            ui.set_min_width(ui.available_width());

            let cx = Ctx {
                state,
                tab: state.active_tab_id(),
                is_active_tab: false,
            };
            if let Some(panel) = state.panels.iter().find(|p| p.id() == state.win().sidebar.active) {
                actions.extend(panel.ui(&cx, ui));
            }
        });

    // The user's drag is authoritative; write it back through an action so the
    // stored width and the rendered width can never disagree.
    let width = response.response.rect.width();
    if (width - state.win().sidebar.width).abs() > 0.5 {
        actions.push(Action::SetSidebarWidth(width));
    }

    // Double-clicking the edge fits the sidebar to its content: the narrowest
    // it can be with no name cropped. Pushed after the write-back above so the
    // fit is what lands, not the width that was just rendered.
    let resized = ui.ctx().read_response(id.with("__resize"));
    if resized.is_some_and(|r| r.double_clicked()) {
        let cx = Ctx {
            state,
            tab: state.active_tab_id(),
            is_active_tab: false,
        };
        let fit = state
            .panels
            .iter()
            .find(|p| p.id() == state.win().sidebar.active)
            .and_then(|p| p.preferred_width(&cx, ui.ctx()))
            .map(|w| w.clamp(WIDTH_RANGE.min, WIDTH_RANGE.max));
        if let Some(fit) = fit {
            // egui keeps its own copy of the panel's size and prefers it to
            // anything we pass in, so a width nobody dragged has to be written
            // there as well — otherwise the state would say one thing and the
            // screen show another.
            let mut outer = response.response.rect;
            match state.win().sidebar.side {
                Side::Left => outer.max.x = outer.min.x + fit,
                Side::Right => outer.min.x = outer.max.x - fit,
            }
            ui.ctx().data_mut(|data| {
                data.insert_persisted(id, egui::PanelState { outer_rect: outer });
            });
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
fn folders_menu(state: &AppState, ui: &mut egui::Ui) -> Vec<Action> {
    use crate::keymap::command::{Command, Target};

    let mut actions = Vec::new();
    // Resolved on click, never per frame: `promote` asks the filesystem whether
    // the target is a directory, and a menu that stats every folder it lists on
    // every frame it is open is filesystem work on the UI thread. What a row
    // shows is decided from state alone.
    let mut entry = |ui: &mut egui::Ui, caption: &str, command: Command, target: Target, enabled: bool| {
        if ui
            .add_enabled(enabled, egui::Button::new(caption))
            .clicked()
        {
            ui.close();
            actions.extend(command.to_action_for(state, &target));
        }
    };

    super::context_menu::scrolled(state, ui, |ui| {
        entry(ui, "Load Folder…", Command::AddFolder, Target::None, true);
        entry(ui, "Edit Folders…", Command::EditFolders, Target::None, true);
        ui.separator();
        if state.folders.is_empty() {
            ui.add_enabled(false, egui::Button::new("No folders yet"));
        }
        for folder in &state.folders {
            entry(
                ui,
                &folder.display().to_string(),
                // The same command the tree's "Add Folder to Sidebar" uses:
                // one name, one behaviour, wherever it is invoked from — and
                // it adds a root rather than replacing what is there.
                Command::Promote,
                Target::Paths(vec![folder.clone()]),
                // Always a live row. Already in the sidebar means `Promote`
                // resolves to no action, so the click is a no-op — which is
                // the whole of "existing folders are not replaced".
                true,
            );
        }
        ui.separator();
        entry(
            ui,
            "Clear Missing Folders",
            Command::ClearMissingFolders,
            Target::None,
            true,
        );
    });
    actions
}
