pub mod editor;
pub mod picture;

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

/// What draws a document in a tab of its own.
pub fn content_of(doc: Option<&crate::state::document::Document>) -> Box<dyn TabContent> {
    match doc.is_some_and(|doc| doc.picture.is_some()) {
        true => Box::new(picture::PictureTab),
        false => Box::new(editor::EditorTab { chrome: editor::Chrome::FULL }),
    }
}

/// A file's name is the tab's name, unless another tab in this window says the
/// same word — then both grow upwards until they don't. A buffer with no path
/// has only the one name it was given.
fn title_of(cx: &Ctx<'_>) -> String {
    let Some(doc) = cx.tab.and_then(|tab| cx.state.doc_of(tab)) else {
        return "?".into();
    };
    match doc.path.as_deref() {
        Some(path) => cx.state.tab_label(path),
        None => doc.title(),
    }
}

fn path_of(cx: &Ctx<'_>) -> Option<String> {
    cx.state.doc_of(cx.tab?)?.path.as_ref().map(|path| path.display().to_string())
}
