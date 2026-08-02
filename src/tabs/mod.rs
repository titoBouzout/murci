pub mod editor;
pub mod welcome;

use crate::state::action::Action;
use crate::ui::Ctx;

/// A tab is an immutable descriptor. Its mutable view state lives in
/// `AppState.views`, and `ui` takes `&self` — so a tab *cannot* mutate state
/// while rendering. That is a compile error, not a convention.
pub trait TabContent {
    fn title(&self, cx: &Ctx<'_>) -> String;
    fn tooltip(&self, _cx: &Ctx<'_>) -> Option<String> {
        None
    }
    fn is_dirty(&self, _cx: &Ctx<'_>) -> bool {
        false
    }
    /// What this content draws around its text. A popup measures itself around
    /// what is inside it, and the gutter is part of what is inside it — asked
    /// here so there is one answer rather than one in the widget and a guess
    /// in the frame.
    fn chrome(&self) -> editor::Chrome {
        editor::Chrome::BARE
    }
    fn ui(&self, cx: &Ctx<'_>, ui: &mut egui::Ui) -> Vec<Action>;
}
