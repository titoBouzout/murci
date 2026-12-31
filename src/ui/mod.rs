pub mod button;
pub mod caret;
pub mod color;
pub mod completion;
pub mod context_menu;
pub mod dialog;
#[cfg(target_os = "linux")]
pub mod ghost_image;
pub mod groups;
pub mod icon;
pub mod in_order;
pub mod ink;
pub mod menu;
pub mod palette;
pub mod popup;
pub mod progress;
pub mod report;
pub mod settings;
pub mod shelf;
pub mod sidebar;
pub mod statusbar;
pub mod tabbar;
pub mod theme;
pub mod tooltip;
pub mod words;

use crate::state::action::{Action, Side};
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
fn dropped(state: &AppState, ctx: &egui::Context) -> Vec<Action> {
    let paths: Vec<std::path::PathBuf> = ctx.input(|i| {
        i.raw
            .dropped_files
            .iter()
            .map(|f| f.path().to_path_buf())
            .collect()
    });
    // A drop of *ours*, come back to us the long way round. On Wayland a tab
    // carried out of its window is carried by the compositor, and the window
    // it lands on is told by the compositor rather than by the pointer — which
    // it never sees, because the drag holds it. The path is empty because
    // there is nothing to say: what is in the air is already in `pending_drop`
    // here, and all that was wanted from the desktop was *which window*.
    if paths.iter().any(|path| path.as_os_str().is_empty()) {
        return match state.dropped_waiting() {
            true => vec![Action::TakeDropped(state.win().id)],
            false => Vec::new(),
        };
    }
    // A folder among them is found out where it is opened.
    paths.into_iter().map(Action::OpenPath).collect()
}

/// Whether what is dragged over the window is text and no file.
pub fn is_text(over: &egui::HoveredFile) -> bool {
    over.path.is_none() && over.mime == "text/plain"
}

/// Say that a drop would land here, while one is being dragged over. A window
/// that reacts only after the button is released is a window you cannot tell
/// is a drop target.
fn drop_hint(state: &AppState, ui: &egui::Ui) {
    // Text says itself where in the page it would land.
    if ui.ctx().input(|i| i.raw.hovered_files.iter().all(is_text)) {
        return;
    }
    light_window(state, ui);
}

/// The whole window, lit as the place something let go of would land.
fn light_window(state: &AppState, ui: &egui::Ui) {
    light(state, ui, ui.ctx().content_rect());
}

/// Part of it.
fn light(state: &AppState, ui: &egui::Ui, rect: egui::Rect) {
    let painter = ui.ctx().layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::unique(("drop-hint", state.win().id.0)),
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
    light_window(state, ui);
}

/// How strongly a surface drawn over the document shades what it covers: the
/// hue is the scheme's `shadow`, the strength is fixed so an edge's shade stays
/// a hairline's worth of dark on a light page and a dark one alike.
const SHADOW_ALPHA: u8 = 48;

/// How dark the shadow under a raised surface is at its darkest, directly
/// under the box. Lower than `SHADOW_ALPHA` on purpose: an edge's shade is a
/// hairline's worth of dark in a few points, and a popup's is spread over
/// `shadow_blur` points all the way round, so the same alpha would read as a
/// bruise round every box.
pub const RAISED_ALPHA: u8 = 64;

/// The one shadow every surface the editor raises over the page is drawn with
/// — the palette, a menu, a tooltip, a popup, the colour wheel, the prose
/// report, a dialog, and egui's own frames through `Theme::apply`.
///
/// One function rather than a literal at each box, because a shadow is what
/// says "this is above that": eight boxes with eight offsets and eight alphas
/// are eight different heights above the same page, which is a thing the user
/// reads without being able to name.
///
/// Centred — `offset` is zero — so nothing has to agree about where the light
/// is; see `Metrics::shadow_blur`.
///
/// **One shadow per thing.** A box drawn inside another box that already has
/// one gets no shadow of its own: two shadows on one edge are twice as dark
/// there as the number says, and the inner one is a shadow cast onto the
/// surface it is sitting on rather than onto the page.
pub fn shadow(metrics: &crate::user::theme::Metrics) -> egui::epaint::Shadow {
    egui::epaint::Shadow {
        offset: [0, 0],
        blur: metrics.shadow_blur.round().max(0.0) as u8,
        spread: 0,
        color: egui::Color32::from_black_alpha(RAISED_ALPHA),
    }
}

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
/// triangles, so a gradient costs what a line does. `color` is the scheme's
/// `shadow`, at the strength an edge's shade is drawn with here.
pub fn shadow_x(painter: &egui::Painter, edge: f32, width: f32, color: egui::Color32, y: egui::Rangef) {
    if width == 0.0 {
        return;
    }
    let dark = color.gamma_multiply(SHADOW_ALPHA as f32 / 255.0);
    let mut mesh = egui::Mesh::default();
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
    let handed_over = handed_over_id(ui.ctx().viewport_id());
    if ui.ctx().data_mut(|d| d.remove_temp::<bool>(handed_over)).is_some() {
        handed_over_drag(ui.ctx());
    }
    // The settings window is a page about the editor, not a place you work: no
    // tabs, no sidebar, no status line, and no chords either — every command
    // there is about a document or about the window's own tabs, and Ctrl+N in
    // a window with no tab bar would open a file where nothing could show it.
    // What it does answer is Escape and its own three buttons.
    if state.win().settings.is_some() {
        let mut actions = settings::ui(state, ui);
        words::menu(state, ui, &mut actions);
        return actions;
    }

    // A modal is modal: while one is up nothing else in the window can be
    // reached, so the chords are not dispatched and the drop is not taken.
    // `egui::Modal` stops the pointer; this is what stops the keyboard.
    let blocked = state.win().dialog.is_some();

    // Keymap first: a bound chord is consumed here, so it can never also reach
    // the widget under the pointer.
    let mut actions = if blocked || context_menu::takes_keys(ui.ctx()) {
        Vec::new()
    } else {
        // The map of whatever surface has the keyboard first: what it claims
        // is consumed there, and everything it does not carries on to the main
        // map below it. So Ctrl+S saves from the sidebar and Down moves a row,
        // without either file knowing what is in the other.
        use crate::keymap::command::Target;
        use crate::keymap::Layer;
        let over = if state.win().palette.is_some() {
            Some((Layer::Palette, Target::None))
        } else if let Some(target) = shelf::field_with_keyboard(state, ui.ctx()) {
            Some((Layer::Field, target))
        } else if state.tree_has_keyboard() {
            // Dispatched *with* the tree's selection: a key points at nothing,
            // and in the sidebar the thing nothing in particular means is the
            // rows that are picked. So `delete` here is those rows, without
            // every command having to ask which half of the window it is in.
            Some((Layer::Tree, Target::Selection))
        } else {
            None
        };
        let mut actions = match &over {
            Some((layer, target)) => state.keymaps.get(*layer).dispatch_for(state, ui.ctx(), target),
            None => Vec::new(),
        };
        // A key passed on by a find row's field still says it was pressed there.
        let from = match over {
            Some((Layer::Field, target)) => target,
            _ => Target::None,
        };
        actions.extend(state.keymaps.get(Layer::Main).dispatch_for(state, ui.ctx(), &from));
        actions.extend(dropped(state, ui.ctx()));
        // A list of completions that is no longer about anything: the caret
        // walked out of the word, the text was undone under it, the keyboard
        // went to the sidebar or a palette opened over the top. It stopped
        // being drawn on the frame that happened — `completions` is checked at
        // the read, so nothing can show a stale one — and this is what stops
        // it sitting there afterwards holding a server's whole answer.
        if state.win().completion.is_some() && state.completions().is_none() {
            actions.push(Action::CloseCompletion);
        }
        actions
    };
    let theme = state.theme();
    let metrics = &theme.metrics;
    let win = state.win().id.0;

    egui::Panel::bottom(egui::Id::unique(("statusbar", win)))
        .exact_size(metrics.statusbar_height)
        // No line above it. The status line is already a band of its own
        // colour against the page, which is what says where the text stops;
        // egui's separator adds a second edge a pixel away from the first, and
        // two edges read as a seam rather than a boundary. It is painted
        // outside the panel's layout, so dropping it moves nothing inside.
        .show_separator_line(false)
        .frame(
            egui::Frame::NONE
                .fill(theme.chrome)
                .inner_margin(metrics.statusbar_padding.margin()),
        )
        .show(ui, |ui| {
            actions.extend(statusbar::ui(state, ui));
        });

    // Which of the two claims its edge first is which of them the other one
    // starts below — panels take what is left of the window in the order they
    // are shown — and the answer is the side the sidebar is on.
    //
    // On the left it is the sidebar, taking the full height, and the tabs
    // begin where the text under them does: the tabs belong to the document,
    // and on that side the sidebar is what the window opens with, down its
    // whole edge.
    //
    // On the right it is the tab bar, all the way across, with the sidebar
    // hanging under it. The corner it would otherwise stand in is the tab
    // bar's end — which is where the window's buttons already are with the
    // sidebar on the left, so they do not move when it is flipped, and the
    // sidebar no longer draws a strip of tab-bar-coloured chrome above itself
    // to stand in for the bar it was covering. It also takes the resize handle
    // off the top band: the handle is the panel's own height, so with the
    // sidebar under the bar there is no longer a strip of drag-the-width
    // running up the side of the tabs.
    let sidebar_first = state.settings().sidebar_side == Side::Left;
    let mut bar_padding = tabbar_padding(ui, metrics);
    if !(sidebar_first && state.sidebar_visible()) {
        bar_padding.left = bar_padding.left.max(sidebar::corner_room(state, ui.ctx()));
    }
    if sidebar_first {
        actions.extend(sidebar::ui(state, ui));
    }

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
    let tabs = egui::Panel::top(egui::Id::unique(("tabbar", win)))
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
                .inner_margin(bar_padding.margin()),
        )
        .show(ui, |ui| ui.max_rect());
    let (title, bar) = (tabs.inner, tabs.response.rect);
    ui.data_mut(|d| d.insert_temp(tabs_id(win), bar));

    if !sidebar_first {
        actions.extend(sidebar::ui(state, ui));
    }

    // The strips after the sidebar: how wide the pages are is what it leaves,
    // and a group along the top has its tabs over its own page.
    let (spots, dividers) = groups::spots(state, bar, title, ui.available_rect_before_wrap());
    let document_area = egui::CentralPanel::no_frame()
        .frame(egui::Frame::NONE.fill(state.scheme().globals().background))
        .show(ui, |_| {});
    for spot in &spots {
        if !spot.is_title {
            ui.painter().rect_filled(spot.bar, 0.0, theme.tabbar);
        }
        let mut strip = ui.new_child(egui::UiBuilder::new().scope_id(egui::Id::unique(("strip", win, spot.group))).max_rect(spot.strip));
        actions.extend(tabbar::ui(state, &mut strip, spot, &spots));
    }
    actions.extend(spots.iter().find_map(|spot| groups::pressed(state, ui, spot)));
    // The one worked in last: it takes the keyboard once the others let go of it.
    let (here, others): (Vec<&groups::Spot>, Vec<&groups::Spot>) = spots.iter().partition(|spot| spot.group == state.win().group());
    for spot in others.into_iter().chain(here) {
        // An id that is not of the order they are drawn in: a press changes that,
        // and what it began goes on in the next frame.
        let mut child = ui.new_child(egui::UiBuilder::new().scope_id(egui::Id::unique(("page", win, spot.group))).max_rect(spot.page));
        child.set_clip_rect(spot.page.intersect(ui.clip_rect()));
        actions.extend(page(state, &mut child, spot.group, blocked));
    }
    actions.extend(groups::dividers(state, ui, &dividers));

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
    words::menu(state, ui, &mut actions);
    if state.win().is_menu_due {
        actions.push(Action::MenuShown);
    }

    actions
}

/// What one group of tabs shows: the shelf of its tab in front, and that tab.
fn page(state: &AppState, ui: &mut egui::Ui, group: crate::state::groups::GroupId, blocked: bool) -> Vec<Action> {
    let mut actions = Vec::new();
    let theme = state.theme();
    let Some(tab) = state.win().front(group).and_then(|index| state.win().tabs.get(index)) else {
        // Beside other groups it is a file on its way that is waited for.
        if state.win().tabs.is_empty() {
            ui.centered_and_justified(|ui| {
                words::label(
                    ui,
                    egui::RichText::new(no_tabs(&state.keymaps, ui.ctx()))
                        .color(state.scheme().globals().gutter_foreground),
                );
            });
        }
        return actions;
    };
    // Between the tabs and the text, because it is about the tab and acts on
    // what is under it: an install waiting to be started, a fetch to watch.
    // Only when the tab in front has one, which is nearly never.
    if state.shelves.contains_key(&tab.id) {
        if state.active_tab_id() != Some(tab.id) {
            shelf::let_go(ui.ctx(), tab.id);
        }
        egui::Panel::top(egui::Id::unique(("shelf", state.win().id.0, group)))
            .exact_size(shelf::height(state, ui, tab.id, ui.available_width() - theme.metrics.shelf_padding.horizontal()))
            // No hairline. The band is its own colour against the page, which
            // is what says where the text stops; egui's separator is drawn
            // with the *parent's* painter, past the panel's edge, so it lands
            // over the first line of the document.
            .show_separator_line(false)
            .frame(
                egui::Frame::NONE
                    .fill(theme.chrome)
                    .inner_margin(theme.metrics.shelf_padding.margin()),
            )
            .show(ui, |ui| actions.extend(shelf::ui(state, ui, tab.id)));
    }
    egui::CentralPanel::no_frame().show(ui, |ui| {
        let cx = Ctx {
            state,
            tab: Some(tab.id),
            // A popup that was asked for has the keyboard: it is a view like
            // any other, and only one view can be typed into at a time. Which
            // one is `Window::focus`'s answer and not a second one here. The
            // palette and a question take it too, being over the same window.
            is_active_tab: state.focus() == Some(tab.id) && state.win().palette.is_none() && !blocked,
        };
        actions.extend(tab.content.ui(&cx, ui));
    });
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
        egui::Id::unique(("carried", window.0)),
    ))
}

/// What the pointer is carrying, once it has carried it off the window.
///
/// A window can only paint inside itself, so the thing in the pointer's hand
/// vanished at the edge and the cursor shape was all that was left of it — the
/// gesture said "you are holding nothing" for the whole of the part where you
/// are choosing where to put it. So past the edge it is drawn by a window of
/// its own: a borderless, transparent, always-on-top scrap that the pointer
/// goes straight through, moved to follow it. The same shapes either way, so
/// crossing the edge changes where the tab is drawn and nothing about what it
/// looks like.
///
/// `shapes` are in the ghost's own coordinates — its top-left is the origin —
/// which is what makes them a thing that can be replayed into another window at
/// all, and what keeps them identical from frame to frame while the pointer
/// travels.
/// What the ghost *is*, for the display server that has to carry it when this
/// window cannot draw it: what a drop outside means, and what the thing is to
/// anybody outside the program.
///
/// Wayland reads it, and Windows for what is dragged to another program. On X11 the ghost is a window of ours and the drop is
/// settled between our own windows without the desktop being involved at all,
/// so nothing has to be said about it in anybody else's vocabulary.
///
/// The two things a pointer can carry out of a window, named so that a ghost
/// can say which it is without holding an `Action` — the drop is decided where
/// it lands, not where it was picked up.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[derive(Clone)]
pub enum Carrying {
    /// A tab, by its place in the strip it left.
    Tab(usize),
    /// Rows out of the file tree.
    Paths(Vec<std::path::PathBuf>),
}

#[cfg(target_os = "linux")]
impl Carrying {
    /// What letting go of it outside every window of ours means.
    pub fn dropped_outside(&self) -> Action {
        match self {
            Self::Tab(index) => Action::DropTab(*index),
            Self::Paths(paths) => Action::DropPaths(paths.clone()),
        }
    }
}

#[derive(Clone)]
pub struct Ghost {
    /// Where the pointer is on the desktop, when the display server says where
    /// windows are: a window can only be *placed* where that is known, so this
    /// is `None` on Wayland and the ghost is not shown there — the same reason
    /// `Carried` gives, and the same nothing-to-be-done about it.
    pub at: Option<egui::Pos2>,
    /// How big the thing is, which is how big its window is.
    pub size: egui::Vec2,
    /// Where the pointer has hold of it, from its top-left: what the drag
    /// started on stays under the pointer, out here as much as in the row.
    pub grab: egui::Vec2,
    /// The window it came out of. Recorded because the ghost is acted on after
    /// every window has been drawn, when "the current window" is whichever one
    /// happened to be drawn last — which is how a tab dragged out of the first
    /// window was dropped as if it had come from the second.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    pub window: crate::state::window::WindowId,
    pub shapes: Vec<egui::epaint::ClippedShape>,
    /// What it is, for the one display server that has to be told. See
    /// `Carrying`.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    pub what: Carrying,
    /// The key that copies a dragged file was held as it left the window: it is
    /// for the program it is let go of over, and opens no window here. Ctrl, as
    /// on Windows; a Mac's is Option. The program under it reads the key too.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    pub hand_over: bool,
}

/// What an empty window says: the keys that fill it, as the keymap has them.
fn no_tabs(keymaps: &crate::keymap::Keymaps, ctx: &egui::Context) -> String {
    use crate::keymap::{command::Target, Command};
    let keys: Vec<String> = [Command::NewFile, Command::OpenFile]
        .iter()
        .filter_map(|command| Some(keymaps.chord_for(command, &Target::None)?.text(ctx)))
        .collect();
    match keys.is_empty() {
        true => "No tabs open".to_string(),
        false => format!("No tabs open — {}", keys.join(" or ")),
    }
}

/// The one ghost. Two things cannot be in one hand, so there is one of these
/// for the whole program rather than one per window — and it lives in egui's
/// data, which every viewport shares, because the window that records it is
/// never the window that draws it.
pub(crate) fn ghost_id() -> egui::Id {
    egui::Id::unique("carried-ghost")
}

/// Draw what the pointer is carrying, wherever the pointer has taken it: into
/// this window's own layer while it is still inside, into the ghost once it is
/// out. `paint` is handed the painter and the rectangle to draw in — which is
/// the one it was given while the pointer is here, and the same rectangle at
/// the origin while it is out there, since a ghost's window starts where the
/// thing does.
///
/// Recording is drawing: the shapes are painted into a scratch layer and taken
/// straight back out of it, so the thing is described exactly once and by the
/// code that knows what it looks like. Taking them out is what stops them being
/// painted here as well — half a tab against the window's edge under a whole
/// one in the ghost is two tabs, and the seam between them moves.
pub fn carried<T>(
    ctx: &egui::Context,
    window: crate::state::window::WindowId,
    rect: egui::Rect,
    pointer: egui::Pos2,
    #[cfg(any(target_os = "linux", target_os = "macos", windows))] what: Carrying,
    paint: impl FnOnce(&egui::Painter, egui::Rect) -> T,
) -> T {
    if ctx.viewport_rect().contains(pointer) {
        // Still ours to draw. Nothing is left in the ghost, so the window it
        // had goes on the frame the pointer comes back in.
        ctx.data_mut(|d| d.remove::<Ghost>(ghost_id()));
        let mut painter = carried_layer(ctx, window);
        painter.set_opacity(CARRIED_OPACITY);
        return paint(&painter, rect);
    }

    let layer = egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::unique(("carried-record", window.0)),
    );
    let mut painter = ctx.layer_painter(layer);
    painter.set_opacity(CARRIED_OPACITY);
    let out = paint(&painter, egui::Rect::from_min_size(egui::Pos2::ZERO, rect.size()));
    // The whole layer, emptied: it is ours alone and holds exactly what was
    // just painted into it, so there is no index arithmetic to get wrong and
    // nothing of anyone else's to take away.
    let list = ctx.graphics_mut(|g| std::mem::take(g.entry(layer)));
    let ghost = Ghost {
        at: ctx
            .input(|i| i.viewport().inner_rect)
            .map(|window| window.min + pointer.to_vec2()),
        size: rect.size(),
        grab: pointer - rect.min,
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        window,
        shapes: list.all_entries().cloned().collect(),
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        what,
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        hand_over: ctx.input(|i| if cfg!(target_os = "macos") { i.modifiers.alt } else { i.modifiers.ctrl }),
    };
    ctx.data_mut(|d| d.insert_temp(ghost_id(), ghost));
    out
}

/// The ghost's own window, for as long as there is something in it.
///
/// Taken rather than read: whatever was carried was recorded during this
/// frame's drawing, so an empty hand is simply a frame in which nobody
/// recorded anything, and the window closes because egui closes a viewport
/// that was not shown. Nothing has to remember that a drag ended.
///
/// It is drawn from the frame loop, outside every window, because it is not
/// one of the editor's windows: it holds no tabs, takes no keyboard, and the
/// pointer passes through it — it is the pointer's hand made visible, and it is
/// over whatever the desktop has under it, ours or not.
/// Returns the ghost when it could not be shown this way — no window can be
/// placed where the pointer is, which is Wayland — so that the caller can hand
/// it to the compositor instead, which can. Nothing is drawn in that case, and
/// the caller is the only thing standing between the user and an invisible
/// drag. And when `is_for_another` says it is for another program: that drag is
/// the desktop's.
pub fn ghost(ctx: &egui::Context, is_for_another: impl Fn(&Ghost) -> bool) -> Option<Ghost> {
    let ghost = ctx.data_mut(|d| {
        let ghost = d.get_temp::<Ghost>(ghost_id());
        d.remove::<Ghost>(ghost_id());
        ghost
    });
    let ghost = ghost?;
    let Some(at) = ghost.at.filter(|_| !is_for_another(&ghost)) else {
        return Some(ghost);
    };
    let builder = egui::ViewportBuilder::default()
        .with_position(at - ghost.grab)
        .with_inner_size(ghost.size)
        // Everything that says "this is not a window you work in": no frame to
        // grab, no entry in the task switcher, no focus taken from what the
        // user is dragging over, and a pointer that goes straight through it —
        // without that last one it would be under the pointer for the whole
        // drag and the drop would land on it.
        .with_decorations(false)
        .with_resizable(false)
        .with_taskbar(false)
        .with_active(false)
        // And what it is, said in the desktop's own vocabulary: X11 has a
        // window type for exactly this, and a window manager that knows the
        // word gives it no frame, no place in the task switcher, no focus and
        // no animation on the way up. Ignored everywhere else, which costs
        // nothing — the four lines above already ask for the same things in
        // the terms winit can ask for them in.
        .with_window_type(egui::X11WindowType::Dnd)
        .with_always_on_top()
        .with_transparent(true)
        .with_mouse_passthrough(true);
    ctx.show_viewport_immediate(
        egui::ViewportId::from_hash_of("carried-ghost"),
        builder,
        |ctx, _class| {
            // The shapes back exactly as they were recorded, clip rectangles
            // and all — which is why they go into the layer rather than through
            // a painter, whose one clip rectangle would replace the several
            // they were drawn with. There is nothing to lay out here: the panel
            // is only something with a layer of its own to put them in.
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ctx, |ui| {
                    let layer = ui.layer_id();
                    ui.ctx().graphics_mut(|g| {
                        let list = g.entry(layer);
                        for shape in &ghost.shapes {
                            list.add(shape.clip_rect, shape.shape.clone());
                        }
                    });
                });
        },
    );
    None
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
///
/// The button is let go of as well: to egui it is still down, and while one is
/// down nothing under the pointer is hovered, the window's own edges included.
pub fn handed_over_drag(ctx: &egui::Context) {
    ctx.stop_dragging();
    ctx.input_mut(|i| i.pointer = egui::PointerState::default());
}

/// The same for a drag out of a window that is not the one being drawn, which
/// lets go of it when it next is.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub fn handed_over_drag_of(ctx: &egui::Context, window: egui::ViewportId) {
    ctx.data_mut(|d| d.insert_temp(handed_over_id(window), true));
    ctx.request_repaint_of(window);
}

fn handed_over_id(window: egui::ViewportId) -> egui::Id {
    egui::Id::unique(("a drag was handed over", window))
}

/// The air around what a title bar holds, in the window being drawn.
fn tabbar_padding(ui: &egui::Ui, metrics: &user::theme::Metrics) -> user::theme::Edges {
    match fills_screen(ui) {
        true => user::theme::Edges { top: 0.0, left: 0.0, ..metrics.tabbar_padding },
        false => metrics.tabbar_padding,
    }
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
/// Nothing here runs when the desktop is drawing the frame, as a Mac always is: then the frame is
/// outside our rect and these would only be stealing the first five points of
/// the sidebar.
fn edges(state: &AppState, ui: &egui::Ui) -> Vec<Action> {
    use egui::{Rect, ResizeDirection as Dir, Vec2};

    if !sidebar::window_buttons_shown(state) {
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
            egui::Id::unique(("window-edge", id.0, index)),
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

/// Where a window's tabs were last drawn is kept under this, for what is drawn
/// before them.
fn tabs_id(window: u64) -> egui::Id {
    egui::Id::unique(("where the tabs are", window))
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_empty_window_names_the_keys_the_keymap_has() {
        let ctx = egui::Context::default();
        let said = super::no_tabs(&crate::keymap::Keymaps::default(), &ctx);
        assert!(said.starts_with("No tabs open — ") && said.contains(" or "), "{said}");
    }

    /// The Wayland half of `dropped`, which is a patch rather than a feature:
    /// upstream winit's Wayland backend has no `wl_data_device` at all, so a
    /// file dragged out of a file manager is refused by the compositor and
    /// `HoveredFile` / `DroppedFile` never arrive. Nothing above the backend
    /// can tell the difference between that and "nobody dropped anything", so
    /// a re-vendor that loses the patch loses the feature in silence.
    ///
    /// Workflow rule 5 and `vendor/PATCH.md` are what this is guarding.
    #[test]
    fn the_vendored_windowing_is_still_patched() {
        let module = include_str!(
            "../../vendor/winit/src/platform_impl/linux/wayland/seat/data_device/mod.rs"
        );
        assert!(
            module.contains("MURCI PATCH"),
            "vendor/winit has been re-vendored without our patch — see \
             vendor/PATCH.md and the workflow in AGENTS.md"
        );
        // And the shape of it, so the marker cannot outlive what it marks. The
        // three events are the whole point: without `DroppedFile` nothing
        // opens, and without the other two the window never says it is a drop
        // target — which reads as the drag being refused.
        for event in ["HoveredFile", "HoveredFileCancelled", "DroppedFile"] {
            assert!(
                module.contains(&format!("WindowEvent::{event}")),
                "the Wayland drop no longer produces {event}"
            );
        }
        let windows = include_str!("../../vendor/winit/src/platform_impl/windows/event_loop.rs");
        assert!(
            windows.contains("= short_of_hidden_bars("),
            "vendor/winit maximizes over a taskbar that hides, which then never comes back"
        );
        assert!(
            windows.contains("                forget_apps_use_dark_mode();"),
            "vendor/winit misses that Windows went from light to dark"
        );
        let mac = include_str!("../../vendor/winit/src/platform_impl/macos/app_state.rs");
        assert!(
            mac.contains("application:openURLs:") && mac.contains("platform::macos::opened("),
            "vendor/winit drops the files Finder and the Dock open the program with"
        );
        assert!(
            mac.contains("applicationShouldTerminate:") && mac.contains("platform::macos::quit_asked("),
            "vendor/winit ends the program from a Mac's menu without a question"
        );
        let typing = include_str!("../../vendor/winit/src/platform_impl/macos/view.rs");
        assert!(typing.contains("false => ImeState::Ground,"), "vendor/winit writes again, at the next key, what an input method wrote between two — see vendor/PATCH.md");
        assert!(typing.contains("mouse_buttons_down == 0 && !is_dragged"), "a tab let go of outside a busy Mac's window opens where it was last seen inside — see vendor/PATCH.md");
        assert!(
            typing.matches("self.settle_marked_text();").count() == 2 && typing.contains("is_korean_letter(&")
                && typing.matches("self.is_said_again(&").count() == 2,
            "vendor/winit loses what an input method is composing on a Mac"
        );
        assert!(
            typing.matches("is_reading_key.set(").count() == 2 && typing.contains("else if !self.ivars().is_reading_key.get()"),
            "vendor/winit drops what a Mac's list of emoji inserts"
        );
        for (system, backend) in [
            ("Wayland", include_str!("../../vendor/winit/src/platform_impl/linux/wayland/seat/data_device/mod.rs")),
            ("X11", include_str!("../../vendor/winit/src/platform_impl/linux/x11/event_processor.rs")),
            ("Windows", include_str!("../../vendor/winit/src/platform_impl/windows/drop_handler.rs")),
            ("a Mac", include_str!("../../vendor/winit/src/platform_impl/macos/window_delegate.rs")),
        ] {
            assert!(backend.contains("HoveredText(") && backend.contains("DroppedText("), "vendor/winit takes no text dragged from another program on {system}");
        }
        assert!(
            include_str!("../../vendor/winit/src/platform_impl/windows/window.rs").contains("drop_handler::take_dropped_files("),
            "vendor/winit takes no files dropped into an administrator's Murci"
        );
        assert!(typing.contains("#[method(mouseDownCanMoveWindow)]"), "vendor/winit moves a Mac's window with the tab dragged");
        let shape = include_str!("../../vendor/winit/src/platform_impl/macos/window_delegate.rs");
        assert!(
            shape.contains("saved_frame.set(") && shape.contains("saved_frame.take()"),
            "vendor/winit brings a Mac's window back from full screen in another shape"
        );
        // The device has to be taken for each seat, and the delegate wired up,
        // or the handlers above are code the compositor never calls.
        let seat = include_str!("../../vendor/winit/src/platform_impl/linux/wayland/seat/mod.rs");
        assert!(
            seat.contains("delegate_data_device!(WinitState)")
                && seat.contains("get_data_device(queue_handle, seat)"),
            "vendor/winit binds no data device: a drop is never offered to us"
        );
        let state = include_str!("../../vendor/winit/src/platform_impl/linux/wayland/state.rs");
        assert!(
            state.contains("DataDeviceManagerState::bind"),
            "vendor/winit does not bind wl_data_device_manager"
        );
        // And the source half — the drag icon, which is the only way a drag
        // is visible outside the window it started in on Wayland, and the
        // only way a second window of ours is ever told the pointer is over
        // it while another window holds the button down.
        let source = include_str!(
            "../../vendor/winit/src/platform_impl/linux/wayland/seat/data_device/source.rs"
        );
        assert!(
            source.contains("MURCI PATCH")
                && source.contains("fn start_drag")
                && source.contains("start_drag(&device, &grab.surface, surface.as_ref()"),
            "vendor/winit can no longer start a drag: the ghost would go invisible              at the window's edge — see vendor/PATCH.md and the workflow in AGENTS.md"
        );
        assert!(
            source.contains("top_edges(tools)") && state.contains("delegate_layer!(WinitState)"),
            "vendor/winit no longer says a drag was let go of at the top of a screen"
        );
        assert!(
            source.contains("set_buffer_scale"),
            "the drag icon no longer says its scale, so it is drawn at the wrong size"
        );
        // The hotspot arrives in the picture's pixels and the protocol wants
        // the desktop's units. On a 1x display with no zoom the two are the
        // same number, which is why this is a mistake that survives being
        // tried and needs a test instead.
        assert!(
            source.contains("surface.offset(-(x / scale), -(y / scale))"),
            "the drag icon's hotspot is no longer converted out of buffer pixels:              the tab would sit away from the pointer at any scale but 1"
        );
        let platform = include_str!("../../vendor/winit/src/platform/wayland.rs");
        assert!(
            platform.contains("pub fn start_drag"),
            "vendor/winit no longer exposes start_drag, which app.rs calls"
        );
        // The mime type is the handshake between the two halves: the source
        // offers it and the receiving side prefers it over the file, which is
        // what makes a tab arrive as a tab rather than as the file it shows.
        // Named in three places, and all three have to agree.
        assert!(
            source.contains("start_drag") && module.contains("application/x-winit-drag"),
            "the receiving side no longer knows the type a drag of ours says it is"
        );
        assert!(
            include_str!("../app.rs").contains("\"application/x-winit-drag\""),
            "app.rs and vendor/winit disagree about what a drag of ours is called"
        );

        // The other half of the patch, which is invisible in exactly the same
        // way: without it every window comes back wherever the compositor
        // feels like putting it — in the middle of the screen, on KDE — and
        // nothing says so, because a session that restores its own rectangles
        // looks like it is doing the work.
        let session = include_str!(
            "../../vendor/winit/src/platform_impl/linux/wayland/types/session.rs"
        );
        assert!(
            session.contains("MURCI PATCH")
                && session.contains("generate_client_code!")
                && session.contains("fn restore"),
            "vendor/winit no longer speaks xdg-session-management: no window \
             comes back where it was left on Wayland — see vendor/PATCH.md"
        );
        assert!(
            state.contains("SessionState::new(globals, queue_handle)"),
            "vendor/winit does not bind xdg_session_manager_v1"
        );
        let window =
            include_str!("../../vendor/winit/src/platform_impl/linux/wayland/window/mod.rs");
        let asked = window.find("session.restore(window.xdg_toplevel()");
        let committed = window.find("window.commit();");
        assert!(
            asked.is_some() && asked < committed,
            "the toplevel's place is no longer asked for before the first \
             commit, which is the only moment the protocol allows"
        );
        assert!(
            platform.contains("pub fn set_session_id")
                && platform.contains("pub fn session_id")
                && platform.contains("pub fn set_toplevel_name"),
            "vendor/winit no longer exposes the session id or the name of the \
             next window, which main.rs and app.rs pass between runs"
        );

        // And the leave to come forward that a launch brings.
        let activation = include_str!("../../vendor/winit/src/platform_impl/linux/wayland/types/xdg_activation.rs");
        assert!(
            activation.contains("MURCI PATCH")
                && window.matches("xdg_activation::take_token").count() == 2
                && platform.contains("pub fn set_activation_token"),
            "vendor/winit no longer raises a window with the token of a launch"
        );

        // The feature the parser needs, which is `x11`'s upstream and is the
        // one line of `Cargo.toml` the patch touches: without it a build of
        // this crate with `wayland` and no `x11` stops compiling.
        let manifest = include_str!("../../vendor/winit/Cargo.toml");
        let wayland = manifest
            .split_once("\nwayland = [")
            .expect("winit's wayland feature has been renamed")
            .1;
        assert!(
            wayland[..wayland.find(']').unwrap_or(0)].contains("percent-encoding"),
            "winit's wayland feature no longer pulls in percent-encoding, which \
             the uri-list parser needs"
        );
    }

    /// The desktop keeps the release of a drag it was handed, and the window's
    /// edges still answer the pointer when it comes back. A Mac's are its own.
    #[test]
    #[cfg(not(target_os = "macos"))]
    fn the_edges_answer_after_a_drag_the_desktop_took_over() {
        use crate::state::action::Action;
        use egui::{CursorIcon, Event, Modifiers, PointerButton, Pos2, Rect, pos2, vec2};
        let state = crate::state::AppState::default();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 600.0));
        let (edge, tabs, page) = (pos2(998.0, 300.0), pos2(700.0, 12.0), pos2(500.0, 300.0));
        for from in [edge, tabs, page] {
            let ctx = egui::Context::default();
            let clock = std::cell::Cell::new(0.0);
            let frame = |event: Option<Event>| {
                clock.set(clock.get() + 0.1);
                let raw = egui::RawInput { time: Some(clock.get()), screen_rect: Some(screen), events: event.into_iter().collect(), ..Default::default() };
                let mut actions = Vec::new();
                let out = crate::testing::frame(&ctx, raw, |ui| actions.extend(super::render(&state, ui)));
                (out.platform_output.cursor_icon, actions.iter().any(|action| matches!(action, Action::ResizeWindow(..) | Action::DragWindow(..))))
            };
            let press = |at: Pos2| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE };
            let hovers = |at: Pos2| {
                frame(Some(Event::PointerMoved(at)));
                frame(None).0
            };
            frame(None);
            assert_eq!(hovers(edge), CursorIcon::ResizeHorizontal);
            hovers(from);
            let pressed = frame(Some(press(from))).1;
            let moved = frame(Some(Event::PointerMoved(from - vec2(30.0, 0.0)))).1;
            match from == page {
                // What a tab or a file dragged out of the window comes to.
                true => super::handed_over_drag_of(&ctx, egui::ViewportId::ROOT),
                false => assert!(pressed || moved, "nothing was handed over from {from:?}"),
            }
            frame(Some(Event::PointerGone));
            hovers(page);
            assert_eq!(hovers(edge), CursorIcon::ResizeHorizontal, "after a drag from {from:?}");
            assert!(frame(Some(press(edge))).1, "it cannot be resized after a drag from {from:?}");
        }
    }
}
