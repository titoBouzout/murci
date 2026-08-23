pub mod filetree;

use crate::state::action::Action;
use crate::ui::Ctx;

/// What the sidebar shows. There is one of these and there is meant to be one:
/// the sidebar is the file tree, and the other things the editor has to say —
/// a search to type, a list of hits, an install to start — are a shelf over the
/// tab they are about, where the answer can be a document instead of a column
/// of cropped lines.
///
/// So this is a trait rather than a pair of free functions for one reason,
/// which is the one that matters: `ui` takes `&self` and returns intents, so a
/// panel cannot mutate state mid-render.
pub trait Panel {
    fn ui(&self, cx: &Ctx<'_>, ui: &mut egui::Ui) -> Vec<Action>;

    /// The narrowest the sidebar can be without cropping this panel's content,
    /// asked for by double-clicking the edge between sidebar and editor.
    /// `None` — the default — means the panel has no opinion and the edge is
    /// left alone.
    fn preferred_width(&self, _cx: &Ctx<'_>, _ctx: &egui::Context) -> Option<f32> {
        None
    }
}
