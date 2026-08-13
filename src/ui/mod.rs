pub mod button;
pub mod color;
pub mod context_menu;
pub mod dialog;
pub mod icon;
pub mod menu;
pub mod palette;
pub mod popup;
pub mod report;
pub mod sidebar;
pub mod statusbar;
pub mod tabbar;
pub mod theme;
pub mod tooltip;

use crate::state::action::Action;
use crate::state::tab::TabId;
use crate::state::AppState;
use crate::user;

/// What a panel or tab is allowed to see while rendering: the whole state, by
/// shared reference. There is no `&mut` anywhere in the render pass.
pub struct Ctx<'a> {
    pub state: &'a AppState,
    pub tab: Option<TabId>,
    pub is_active_tab: bool,
}

/// What the desktop dropped on this window: a file opens, a folder joins the
/// sidebar as a root of its own.
///
/// A folder is not a tab and never was, so dropping one means "show me this
/// beside what I already have" — the same thing *Promote* means from the tree.
/// Per window, because a drop lands in the window it was aimed at.
fn dropped(ctx: &egui::Context) -> Vec<Action> {
    let paths: Vec<std::path::PathBuf> = ctx.input(|i| {
        i.raw
            .dropped_files
            .iter()
            .filter_map(|f| f.path.clone())
            .collect()
    });
    paths
        .into_iter()
        .map(|path| {
            if path.is_dir() {
                Action::AddTreeRoot(path)
            } else {
                Action::OpenPath(path)
            }
        })
        .collect()
}

/// Say that a drop would land here, while one is being dragged over. A window
/// that reacts only after the button is released is a window you cannot tell
/// is a drop target.
fn drop_hint(state: &AppState, ui: &egui::Ui) {
    let hovering = ui.ctx().input(|i| i.raw.hovered_files.len());
    if hovering == 0 {
        return;
    }
    let rect = ui.ctx().content_rect();
    let painter = ui.ctx().layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::new(("drop-hint", state.win().id.0)),
    ));
    painter.rect_filled(rect, 0.0, state.theme().accent.gamma_multiply(0.08));
    painter.rect_stroke(
        rect.shrink(2.0),
        0.0,
        egui::Stroke::new(2.0, state.theme().accent),
        egui::StrokeKind::Inside,
    );
}

/// Say that what is let go of here would land here, while something is in the
/// air over this window — a tab, or rows out of another window's file tree. The
/// same thing `drop_hint` says about a file from the desktop, for the one kind
/// of drop the desktop never tells us about: our own, dragged out of one of our
/// own windows, drawn by that window and clipped to it, so nothing of it reaches
/// this one. Without this, the only sign that a window would take it was it
/// turning up there after the fact.
///
/// The rectangle asked about is this window's own, on the desktop, and the
/// window carrying it is the one that knows where the pointer is: see
/// `Carried` for why it is that way round, and for what happens where the
/// display server keeps window positions to itself.
fn carried_hint(state: &AppState, ui: &egui::Ui) {
    if !state.carrying_here(ui.ctx().input(|i| i.viewport().inner_rect)) {
        return;
    }
    let rect = ui.ctx().content_rect();
    let painter = ui.ctx().layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::new(("carried-drop-hint", state.win().id.0)),
    ));
    painter.rect_filled(rect, 0.0, state.theme().accent.gamma_multiply(0.08));
    painter.rect_stroke(
        rect.shrink(2.0),
        0.0,
        egui::Stroke::new(2.0, state.theme().accent),
        egui::StrokeKind::Inside,
    );
}

/// How dark a surface drawn over the document shades what it covers. Fixed
/// rather than a colour in the scheme: a shadow is what light does, not a
/// choice about the palette, and black at a low alpha darkens a light scheme
/// and a dark one the same way — which a colour picked to sit against one of
/// them would not.
const SHADOW_ALPHA: u8 = 48;

/// The shadow a vertical edge casts sideways, in place of a hairline.
///
/// A rule between two surfaces says they are different; it does not say which
/// of them is on top. Under the gutter and under the minimap that is the whole
/// point — the text scrolls *beneath* them — so the edge is drawn as depth: at
/// its darkest against the edge, gone `width` away from it.
///
/// `edge` is the x the covering surface ends at, `width` how far the shadow
/// reaches, signed: negative falls to the left, which is what a strip against
/// the right of the window casts onto the text beside it. One mesh of two
/// triangles, so a gradient costs what a line does.
pub fn shadow_x(painter: &egui::Painter, edge: f32, width: f32, y: egui::Rangef) {
    if width == 0.0 {
        return;
    }
    let mut mesh = egui::Mesh::default();
    let dark = egui::Color32::from_black_alpha(SHADOW_ALPHA);
    // Premultiplied, so this is "black, fully faded" rather than "white with no
    // alpha": interpolating towards it across the mesh keeps the shadow black
    // all the way out instead of washing through grey.
    let gone = egui::Color32::TRANSPARENT;
    mesh.colored_vertex(egui::pos2(edge, y.min), dark);
    mesh.colored_vertex(egui::pos2(edge, y.max), dark);
    mesh.colored_vertex(egui::pos2(edge + width, y.min), gone);
    mesh.colored_vertex(egui::pos2(edge + width, y.max), gone);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(2, 1, 3);
    painter.add(egui::Shape::mesh(mesh));
}

/// One window: a pure function of `AppState` returning intents.
///
/// Which window is `state.win()` — the frame loop names it before calling, so
/// nothing here has to be told, and a panel that reads "the tab bar" reads the
/// tab bar of the window it is being drawn into. Every panel id carries the
/// window's number, because egui keys panel sizes by id and two windows both
/// calling their sidebar "sidebar" would share one width.
pub fn render(state: &AppState, ui: &mut egui::Ui) -> Vec<Action> {
    // A modal is modal: while one is up nothing else in the window can be
    // reached, so the chords are not dispatched and the drop is not taken.
    // `egui::Modal` stops the pointer; this is what stops the keyboard.
    let blocked = state.win().dialog.is_some();

    // Keymap first: a bound chord is consumed here, so it can never also reach
    // the widget under the pointer.
    let mut actions = if blocked {
        Vec::new()
    } else {
        // The sidebar's map first, and only while the file tree has the
        // keyboard: what it claims is consumed there, and everything it does
        // not — every chord in `keymap.json` that is not about a row — carries
        // on to the map below it. So Ctrl+S saves from the sidebar and Down
        // moves a row, without either file knowing what is in the other.
        let mut actions = match state.tree_has_keyboard() {
            // Dispatched *with* the tree's selection: a key points at nothing,
            // and in the sidebar the thing nothing in particular means is the
            // rows that are picked. So `delete` here is those rows, without
            // every command having to ask which half of the window it is in.
            true => state.tree_keymap.dispatch_for(
                state,
                ui.ctx(),
                &crate::keymap::command::Target::Selection,
            ),
            false => Vec::new(),
        };
        actions.extend(state.keymap.dispatch(state, ui.ctx()));
        actions.extend(dropped(ui.ctx()));
        actions
    };
    let theme = state.theme();
    let metrics = &theme.metrics;
    let win = state.win().id.0;

    egui::Panel::bottom(egui::Id::new(("statusbar", win)))
        .exact_size(metrics.statusbar_height)
        .frame(
            egui::Frame::NONE
                .fill(theme.chrome)
                .inner_margin(metrics.statusbar_padding.margin()),
        )
        .show(ui, |ui| {
            actions.extend(statusbar::ui(state, ui));
        });

    actions.extend(sidebar::ui(state, ui));

    // After the sidebar, which is what keeps the bar over the document rather
    // than over the whole window: panels claim their edge in the order they are
    // shown, so the sidebar takes the full height and the tabs begin where the
    // text under them does. The tabs belong to the document, not to the window.
    //
    // Air above and to the left of the tabs — except when the window is against
    // the edge of the screen, where the tabs take it. Flush with that edge a tab
    // can be hit by throwing the pointer at the top of the screen, or into the
    // corner, which is the whole reason a maximised browser's tabs sit there; a
    // floating window has nothing to slam against, and the band of bar is what
    // keeps it from looking like the tabs were cut off by the frame around them.
    //
    // The gaps *between* the tabs go the same way, and for the same reason: see
    // `tabbar::ui`, where each tab keeps that much of itself as a border on its
    // right instead, so there is nowhere along the strip that is bar rather than
    // tab.
    let tabbar_padding = match fills_screen(ui) {
        true => user::theme::Edges { top: 0.0, left: 0.0, ..metrics.tabbar_padding },
        false => metrics.tabbar_padding,
    };
    egui::Panel::top(egui::Id::new(("tabbar", win)))
        .exact_size(metrics.tabbar_height)
        // egui draws a hairline of its own at a panel's edge, with the *parent*
        // painter — outside the frame, so it lands past the bar's own bottom
        // and reads as a line floating over the first lines of the document.
        // The tab bar does not want one: the tab you are in is the document's
        // own colour and is meant to be continuous with the text under it.
        .show_separator_line(false)
        .frame(
            egui::Frame::NONE
                // Its own colour, a shade under the rest of the chrome: the
                // active tab is the document's own background, and it only
                // reads as sitting *on* the bar if the bar is darker than it.
                .fill(theme.tabbar)
                .inner_margin(tabbar_padding.margin()),
        )
        .show(ui, |ui| {
            actions.extend(tabbar::ui(state, ui));
        });

    let document_area = egui::CentralPanel::no_frame()
        .frame(egui::Frame::NONE.fill(theme.bg))
        .show(ui, |ui| match state.win().active_tab.and_then(|i| state.win().tabs.get(i)) {
            Some(tab) => {
                let cx = Ctx {
                    state,
                    tab: Some(tab.id),
                    // A popup on top has the keyboard: it is a view like any
                    // other, and only one view can be typed into at a time.
                    // — and neither does it while the palette is up, which is
                    // a view of a different kind over the same window.
                    is_active_tab: state.win().popups.is_empty()
                        && state.win().palette.is_none()
                        && !blocked,
                };
                actions.extend(tab.content.ui(&cx, ui));
            }
            None => {
                ui.painter().rect_filled(ui.max_rect(), 0.0, theme.bg);
                ui.centered_and_justified(|ui| {
                    ui.label(
                        egui::RichText::new("No tabs open — Ctrl+N or Ctrl+O")
                            .color(theme.text_dim),
                    );
                });
            }
        });

    // Over everything, because it is over everything: the palette is how a
    // command with no chord is reached, so it has to be reachable from
    // whatever is on screen.
    actions.extend(palette::ui(state, ui, document_area.response.rect));

    // Last, and over the palette too: a question the editor cannot go on
    // without is over everything by definition.
    actions.extend(dialog::ui(state, ui));

    drop_hint(state, ui);
    carried_hint(state, ui);
    actions.extend(edges(state, ui));
    // A tooltip is raised from too many places to hand each of them somewhere
    // to return an action from, so a right-click on one leaves its text where
    // this picks it up — once, here, with the rest of the frame's actions.
    actions.extend(tooltip::taken(ui.ctx()));

    actions
}

/// How solid a thing carried by the pointer is drawn: a tab taken out of its
/// bar, rows taken out of the file tree. Enough of it to read what is in the
/// hand and know which thing it is, little enough that what it is passing over
/// is still legible — it is on its way somewhere, not landing here.
///
/// One number for both, so the two gestures look like the same gesture. It is a
/// shade rather than a colour, which is why it is here and not in `colors.json`
/// — what is faded is whatever the thing is drawn in.
pub const CARRIED_OPACITY: f32 = 0.75;

/// The layer whatever the pointer is carrying is drawn on: above everything
/// this window draws, and clipped to nothing, because the whole of the gesture
/// is that the thing has left where it lives. One layer per window and one for
/// all of them — a tab and a row of the file tree cannot be in the same hand at
/// the same time — so what is painted into it later is simply on top, which is
/// how the file tree keeps its drop line over the rows it is promising a place
/// to.
pub fn carried_layer(
    ctx: &egui::Context,
    window: crate::state::window::WindowId,
) -> egui::Painter {
    ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::new(("carried", window.0)),
    ))
}

/// Let go of a drag the window manager has just taken over.
///
/// `StartDrag` and `BeginResize` hand the pointer to the display server, which
/// grabs it for the move and keeps the button release: it never arrives here.
/// egui clears its dragged widget on that release and on nothing else, so the
/// handle the drag started from stays "being dragged" indefinitely — and while
/// a widget is dragged egui hovers nothing else and starts no new drag, so the
/// next grab of the same strip, and every click on a tab beside it, is dropped
/// until some unrelated press-release pair happens to come in. That is the
/// "debounce" the user feels; there is no timer anywhere.
///
/// So the frame the window manager takes over is the frame we stop dragging:
/// the drag is no longer ours to be in the middle of. It has to be called from
/// inside the window it belongs to — `dragged` is per viewport, and by the time
/// the command is sent in `app`, the viewport being drawn is the root one.
pub fn handed_over_drag(ctx: &egui::Context) {
    ctx.stop_dragging();
}

/// Is this window against the edges of the screen — maximized, or fullscreen?
///
/// The window manager is the one that knows, so it is asked of the viewport
/// being drawn each frame rather than remembered here: a window can be
/// maximized, restored or tiled by means that never pass through the editor,
/// and a copy of the answer would be wrong from that moment until something
/// happened to correct it.
fn fills_screen(ui: &egui::Ui) -> bool {
    ui.ctx().input(|i| {
        i.viewport().maximized.unwrap_or(false) || i.viewport().fullscreen.unwrap_or(false)
    })
}

/// The window's frame, for a window that has none.
///
/// With `window_decorations` off there is no title bar to drag and no border
/// to pull, so the shell has to be both: the blank end of the tab strip moves
/// the window, and the outermost few points of it resize the window. Eight
/// handles, over everything, drawing nothing — the only thing they change is
/// the cursor, and only while the pointer is actually on one.
///
/// Nothing here runs when the desktop is drawing the frame: then the frame is
/// outside our rect and these would only be stealing the first five points of
/// the sidebar.
fn edges(state: &AppState, ui: &egui::Ui) -> Vec<Action> {
    use egui::{Rect, ResizeDirection as Dir, Vec2};

    if state.settings().window_decorations {
        return Vec::new();
    }
    // Nor when the window fills the screen. There is nothing to pull an edge
    // out to, so the handles do nothing but take the first five points of
    // whatever is against the edge — and along the top that is the row of tabs,
    // which reaches it there: clicking a tab near its top edge started a resize
    // the compositor refused instead of selecting the tab.
    if fills_screen(ui) {
        return Vec::new();
    }
    let mut actions = Vec::new();
    let rect = ui.ctx().content_rect();
    let id = state.win().id;
    // The same strip you grab to drag the sidebar or a popup's edge: pulling
    // the window out by its own edge is the same gesture, so it is the same
    // number of points to aim at.
    let edge = state.metrics().grip;
    // Corners first, so the twelve points where two edges meet resize both
    // ways rather than whichever edge happened to be tested first.
    let handles = [
        (Rect::from_min_max(rect.min, rect.min + Vec2::splat(edge * 2.0)), Dir::NorthWest, egui::CursorIcon::ResizeNwSe),
        (Rect::from_min_max(rect.max - Vec2::splat(edge * 2.0), rect.max), Dir::SouthEast, egui::CursorIcon::ResizeNwSe),
        (Rect::from_min_max(egui::pos2(rect.right() - edge * 2.0, rect.top()), egui::pos2(rect.right(), rect.top() + edge * 2.0)), Dir::NorthEast, egui::CursorIcon::ResizeNeSw),
        (Rect::from_min_max(egui::pos2(rect.left(), rect.bottom() - edge * 2.0), egui::pos2(rect.left() + edge * 2.0, rect.bottom())), Dir::SouthWest, egui::CursorIcon::ResizeNeSw),
        (Rect::from_min_max(rect.min, egui::pos2(rect.right(), rect.top() + edge)), Dir::North, egui::CursorIcon::ResizeVertical),
        (Rect::from_min_max(egui::pos2(rect.left(), rect.bottom() - edge), rect.max), Dir::South, egui::CursorIcon::ResizeVertical),
        (Rect::from_min_max(rect.min, egui::pos2(rect.left() + edge, rect.bottom())), Dir::West, egui::CursorIcon::ResizeHorizontal),
        (Rect::from_min_max(egui::pos2(rect.right() - edge, rect.top()), rect.max), Dir::East, egui::CursorIcon::ResizeHorizontal),
    ];
    // Registered last in the frame, which is what puts them on top: egui gives
    // an overlap to whichever widget claimed it most recently, so the five
    // points at the window's edge belong to the frame rather than to the
    // sidebar's own resize handle sitting under them.
    for (index, (handle, direction, cursor)) in handles.into_iter().enumerate() {
        let response = ui.interact(
            handle,
            egui::Id::new(("window-edge", id.0, index)),
            egui::Sense::drag(),
        );
        if response.hovered() || response.dragged() {
            ui.ctx().set_cursor_icon(cursor);
        }
        if response.drag_started() {
            actions.push(Action::ResizeWindow(id, direction));
            handed_over_drag(ui.ctx());
        }
    }
    actions
}
