pub mod diagnostics;
pub mod filetree;
pub mod search;

use crate::state::action::Action;
use crate::ui::Ctx;

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PanelId {
    Files,
    Search,
    Diagnostics,
}

/// A sidebar panel. Like tabs, `ui` takes `&self` and returns intents, so a
/// panel cannot mutate state mid-render. Adding a panel is one impl plus one
/// line in `default_panels`.
pub trait Panel {
    fn id(&self) -> PanelId;
    fn title(&self) -> &'static str;
    fn icon(&self) -> &'static str;
    fn ui(&self, cx: &Ctx<'_>, ui: &mut egui::Ui) -> Vec<Action>;
}

pub fn default_panels() -> Vec<Box<dyn Panel>> {
    vec![
        Box::new(filetree::FileTreePanel),
        Box::new(search::SearchPanel),
        Box::new(diagnostics::DiagnosticsPanel),
    ]
}
