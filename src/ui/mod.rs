pub mod context_menu;
pub mod menu;
pub mod popup;
pub mod sidebar;
pub mod statusbar;
pub mod tabbar;
pub mod theme;

use crate::state::action::Action;
use crate::state::tab::TabId;
use crate::state::AppState;

/// What a panel or tab is allowed to see while rendering: the whole state, by
/// shared reference. There is no `&mut` anywhere in the render pass.
pub struct Ctx<'a> {
    pub state: &'a AppState,
    pub tab: Option<TabId>,
    pub is_active_tab: bool,
}

/// The whole frame: a pure function of `AppState` returning intents.
pub fn render(state: &AppState, ui: &mut egui::Ui) -> Vec<Action> {
    // Keymap first: a bound chord is consumed here, so it can never also reach
    // the widget under the pointer.
    let mut actions = state.keymap.dispatch(state, ui.ctx());
    let theme = &state.theme;

    egui::Panel::top("menubar")
        .exact_size(26.0)
        .frame(egui::Frame::NONE.fill(theme.chrome).inner_margin(2.0))
        .show(ui, |ui| {
            actions.extend(menu::ui(state, ui));
        });

    egui::Panel::bottom("statusbar")
        .exact_size(22.0)
        .frame(
            egui::Frame::NONE
                .fill(theme.chrome)
                .inner_margin(egui::Margin::symmetric(8, 2)),
        )
        .show(ui, |ui| {
            actions.extend(statusbar::ui(state, ui));
        });

    actions.extend(sidebar::ui(state, ui));

    egui::Panel::top("tabbar")
        .exact_size(31.0)
        .frame(egui::Frame::NONE.fill(theme.chrome))
        .show(ui, |ui| {
            actions.extend(tabbar::ui(state, ui));
        });

    egui::CentralPanel::no_frame()
        .frame(egui::Frame::NONE.fill(theme.bg))
        .show(ui, |ui| match state.active_tab.and_then(|i| state.tabs.get(i)) {
            Some(tab) => {
                let cx = Ctx {
                    state,
                    tab: Some(tab.id),
                    // A popup on top has the keyboard: it is a view like any
                    // other, and only one view can be typed into at a time.
                    is_active_tab: state.popups.is_empty(),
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

    actions
}
