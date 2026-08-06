pub mod filetree;
pub mod search;

use crate::state::action::Action;
use crate::ui::Ctx;

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PanelId {
    Files,
    Search,
}

/// A name this build does not know is the files panel, not a parse error: a
/// settings file still naming a panel that no longer exists — `diagnostics`,
/// which the status bar says better than a list ever did — must not take the
/// rest of the user's settings down with it.
impl<'de> serde::Deserialize<'de> for PanelId {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let name = String::deserialize(d)?;
        Ok(match name.as_str() {
            "search" => PanelId::Search,
            _ => PanelId::Files,
        })
    }
}

/// A sidebar panel. Like tabs, `ui` takes `&self` and returns intents, so a
/// panel cannot mutate state mid-render. Adding a panel is one impl plus one
/// line in `default_panels`.
pub trait Panel {
    fn id(&self) -> PanelId;
    /// What the sidebar's strip calls this panel, and the glyph it wears there.
    fn title(&self) -> &'static str;
    fn icon(&self) -> &'static str;
    fn ui(&self, cx: &Ctx<'_>, ui: &mut egui::Ui) -> Vec<Action>;

    /// The narrowest the sidebar can be without cropping this panel's content,
    /// asked for by double-clicking the edge between sidebar and editor.
    /// `None` — the default — means the panel has no opinion and the edge is
    /// left alone.
    fn preferred_width(&self, _cx: &Ctx<'_>, _ctx: &egui::Context) -> Option<f32> {
        None
    }
}

pub fn default_panels() -> Vec<Box<dyn Panel>> {
    vec![
        Box::new(filetree::FileTreePanel),
        Box::new(search::SearchPanel),
    ]
}
