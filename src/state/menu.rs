//! What can be done with what a context menu was opened on.
//!
//! Most of it is in hand, and is read each time a row is drawn. What only the
//! disk knows is asked once, when the menu opens, and is everybody's answer
//! until it is opened again: no row asks for itself.

use crate::user::settings::StatusItem;
use super::*;
use crate::git::{Op, Repo, Standing};

/// Whether a row can do anything.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Offer {
    Yes,
    /// It means something here, and there is nothing for it to do now: greyed.
    NotNow,
    /// It will never do anything here: left out.
    Never,
}

/// What was found out for the menu that is up.
pub struct MenuAbout {
    request: u64,
    pub target: Target,
    in_conflict: bool,
    git: Git,
    /// Stops whatever is still being asked.
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

enum Git {
    Unknown,
    In { repos: Vec<Repo>, is_asked: bool, standing: Option<Standing> },
}

impl Drop for MenuAbout {
    fn drop(&mut self) {
        self.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

impl AppState {
    /// A menu came up on this. Looks for its repositories if it has rows for
    /// them, which is a look or two up a path.
    pub(super) fn menu_opened(&mut self, target: Target, is_about_git: bool, w: &Workers) {
        let request = self.next_request();
        let view = match &target {
            Target::Char { view, .. } => self.views.get(view),
            _ => None,
        };
        let in_conflict = view.and_then(|view| Some((view, self.docs.get(view.doc)?))).is_some_and(|(view, doc)| {
            let line = |caret: &Caret| doc.text.char_to_line(caret.cursor.min(doc.len_chars()));
            conflict::is_any_inside(&doc.text, view.carets().iter().map(line))
        });
        if is_about_git
            && let Some(Action::GitRun { op, paths, .. }) = Command::Git(Op::Status).to_action_for(self, &target)
        {
            let tx = w.actions.clone();
            crate::workers::start("menu", move || {
                let _task = progress::Work::new("Looking for the repository").passing().start(&tx);
                let _ = tx.send(Action::MenuRepos { request, repos: crate::git::places(&op, &paths) });
            });
        }
        self.menu = Some(MenuAbout { request, target, in_conflict, git: Git::Unknown, cancel: Default::default() });
    }

    pub(super) fn menu_repos(&mut self, request: u64, repos: Vec<Repo>) {
        if let Some(menu) = self.menu.as_mut().filter(|menu| menu.request == request) {
            menu.git = Git::In { repos, is_asked: false, standing: None };
        }
    }

    /// A row that turns on what git says of the files is on screen. Asked for
    /// then and not before: in a big repository git takes a while to say.
    pub(super) fn menu_asks_git(&mut self, w: &Workers) {
        let Some(menu) = &mut self.menu else { return };
        let Git::In { repos, is_asked: is_asked @ false, .. } = &mut menu.git else { return };
        *is_asked = true;
        crate::workers::git::standing(&w.actions, menu.request, repos.clone(), menu.cancel.clone());
    }

    pub(super) fn menu_standing(&mut self, request: u64, found: Standing) {
        if let Some(menu) = self.menu.as_mut().filter(|menu| menu.request == request)
            && let Git::In { standing, .. } = &mut menu.git
        {
            *standing = Some(found);
        }
    }

    /// Whether a row that turns on what git says of the files should ask.
    pub fn menu_wants_git(&self, action: &Action) -> bool {
        matches!(action, Action::GitRun { op, .. } if op.turns_on_standing())
            && self.menu.as_ref().is_some_and(|menu| matches!(&menu.git, Git::In { repos, is_asked: false, .. } if !repos.is_empty()))
    }

    /// Whether what a row would do is there to be done. `about` is what was
    /// found out for this menu, once it has been.
    pub fn offers(&self, action: &Action, about: Option<&MenuAbout>) -> Offer {
        let now = |can: bool| if can { Offer::Yes } else { Offer::NotNow };
        let ever = |can: bool| if can { Offer::Yes } else { Offer::Never };
        let doc_in = |view: &TabId| self.views.get(view).and_then(|view| self.docs.get(view.doc));
        // On the disk it is what is here, as far as is known.
        let is_as_saved = |doc: &Document| doc.path.as_ref().is_some_and(|path| !doc.edited() && !self.conflicts.contains(path));
        let is_empty = |doc: &Document| doc.len_chars() == 0;
        match action {
            Action::Undo { tab } => now(self.can_undo(*tab)),
            Action::InvertSelection { tab } => now(self.views.get(tab).is_some_and(|view| view.has_selection())),
            Action::UnfoldAll { tab } => now(self.views.get(tab).is_some_and(|view| !view.folds.is_empty())),
            Action::Edit { tab, .. } | Action::PasteInto(tab, _) if doc_in(tab).is_some_and(|doc| doc.read_only) => Offer::Never,
            Action::Clipboard(ClipOp::Cut) if about.is_some_and(|about| matches!(&about.target, Target::Char { view, .. } if doc_in(view).is_some_and(|doc| doc.read_only))) => Offer::Never,
            Action::Edit { op: EditOp::Conflict(_), .. } => ever(about.is_some_and(|about| about.in_conflict)),
            Action::Edit { tab, op: EditOp::ToggleComment } => ever(doc_in(tab).is_some_and(|doc| {
                self.views[tab].comments_at_carets(doc).any(|comments| !comments.is_none())
            })),
            Action::LayOut { view } => ever(self.can_lay_out(*view)),
            Action::LspQuery { view, kind, .. } => ever(!self.server_declines(*view, *kind)),
            Action::LspServer { view, op: ServerOp::Stop } => {
                now(self.served(*view).iter().any(|by| matches!(self.lsp_status(by), LspStatus::Running(_) | LspStatus::Starting(_))))
            }
            Action::ReopenClosedTab => now(!self.win().closed.is_empty()),
            Action::CloseOtherTabs { keep, .. } => {
                let groups = self.win().groups_of(keep);
                now(self.win().tabs.iter().any(|tab| !tab.is_pinned && !keep.contains(&tab.id) && groups.contains(&tab.group)))
            }
            Action::CloseAllTabs => now(self.win().tabs.iter().any(|tab| !tab.is_pinned)),
            Action::Each(actions) => now(actions.iter().any(|action| self.offers(action, about) == Offer::Yes)),
            Action::SaveAllTabs => now(self.win().tabs.iter().any(|tab| {
                self.results_doc(tab.id).is_some() || self.doc_of(tab.id).is_some_and(|doc| doc.path.is_some() && doc.is_dirty())
            })),
            Action::DiffWithDisk(path) => now(self.doc_by_path(path).and_then(|id| self.docs.get(id)).is_some_and(|doc| !is_as_saved(doc))),
            Action::ReloadTab(index) => {
                let id = self.win().tabs.get(*index).and_then(|tab| self.views.get(&tab.id)).map(|view| view.doc);
                match id.and_then(|id| Some((id, self.docs.get(id)?))) {
                    Some((_, doc)) if doc.path.is_some() => now(!is_as_saved(doc)),
                    // Without a file, what was asked is asked again.
                    Some((id, doc)) => ever(doc.git.as_ref().is_some_and(|run| run.tab) || doc.server_log.is_some() || self.searched_from(id).is_some()),
                    None => Offer::Never,
                }
            }
            // An empty file has nothing to take or to change.
            Action::Clipboard(ClipOp::Cut | ClipOp::Copy) => now(!about.is_some_and(|about| match &about.target {
                Target::Char { view, .. } => doc_in(view).is_some_and(is_empty),
                _ => false,
            })),
            Action::SelectAll { tab } | Action::Edit { tab, op: EditOp::Case(_) } => now(!doc_in(tab).is_some_and(is_empty)),
            Action::GitRun { op, .. } if op.needs_repo() => match about.map(|about| &about.git) {
                None | Some(Git::Unknown) => Offer::NotNow,
                Some(Git::In { repos, .. }) if repos.is_empty() => Offer::Never,
                Some(Git::In { standing, .. }) => now(standing.as_ref().is_none_or(|standing| op.has_work(standing))),
            },
            Action::SetSetting { name, .. } => {
                let is_of_picture = self.active_doc().is_some_and(|doc| doc.picture.is_some());
                let item = StatusItem::ALL.iter().find(|item| item.setting() == *name);
                ever(item.is_none_or(|item| item.is_about(is_of_picture)))
            }
            _ => Offer::Yes,
        }
    }

    /// Whether there is a step back, or may be one kept from before.
    fn can_undo(&self, view: TabId) -> bool {
        let Some(id) = self.views.get(&view).map(|view| view.doc) else { return false };
        self.docs.get(id).is_some_and(|doc| doc.linked.is_some() || !doc.history.steps().is_empty())
            || self.wants_history(id) && !(self.undo_read && self.undo_store.is_empty())
    }

    fn can_lay_out(&self, view: TabId) -> bool {
        let Some(doc) = self.views.get(&view).and_then(|view| self.docs.get(view.doc)) else { return false };
        let Some(path) = doc.path.as_deref().filter(|_| !doc.read_only) else { return false };
        !self.format_settings.candidates(path, doc.syntax.as_deref()).is_empty()
            || self.format_settings.language_server && self.could_ask_server(view) && !self.server_declines(view, Ask::Format)
    }

    /// Whether every server of this view has said it does not answer this. One
    /// that has not started has said nothing.
    fn server_declines(&self, view: TabId, kind: Ask) -> bool {
        let servers = self.served(view);
        !servers.is_empty() && servers.iter().all(|by| self.able.get(by).is_some_and(|able| able.declines.contains(&kind)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offers(state: &AppState, command: Command, target: &Target) -> Offer {
        let action = command.to_action_for(state, target).expect("something to do");
        state.offers(&action, state.menu.as_ref())
    }

    #[test]
    fn a_row_is_there_for_what_there_is_to_do() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(Some("/p/a.unknown".into()), Rope::from_str("one\n")));
        state.open_doc_tab(doc);
        let view = state.active_tab_id().unwrap();
        let (text, tab) = (Target::Char { view, pos: 0 }, Target::Tab(0));
        state.menu_opened(text.clone(), false, &w);
        state.undo_read = true;
        for command in [Command::Undo, Command::UnfoldAll] {
            assert_eq!(offers(&state, command.clone(), &text), Offer::NotNow, "{command:?}");
        }
        let of_tab = [Command::Reload, Command::CompareWithDisk, Command::SaveAll, Command::ReopenClosedTab, Command::CloseOtherTabs { force: false }];
        for command in &of_tab {
            assert_eq!(offers(&state, command.clone(), &tab), Offer::NotNow, "{command:?}");
        }
        assert_eq!(offers(&state, Command::ToggleComment, &text), Offer::Never);
        assert_eq!(offers(&state, Command::ResolveConflict(conflict::Keep::Mine), &text), Offer::Never);

        state.apply(Action::Edit { tab: view, op: EditOp::Insert("<<<<<<< a\n1\n=======\n2\n>>>>>>> b\n".into()) }, &w);
        state.apply(Action::PlaceCursor { tab: view, pos: 11, extend: false }, &w);
        state.apply(Action::NewFile, &w);
        state.menu_opened(text.clone(), false, &w);
        assert_eq!(offers(&state, Command::Undo, &text), Offer::Yes);
        assert_eq!(offers(&state, Command::ResolveConflict(conflict::Keep::Mine), &text), Offer::Yes);
        for command in of_tab.into_iter().filter(|command| *command != Command::ReopenClosedTab) {
            assert_eq!(offers(&state, command.clone(), &tab), Offer::Yes, "{command:?}");
        }
    }

    /// What cannot be edited is copied from, and offers nothing that edits.
    #[test]
    fn a_text_that_only_reads_offers_no_edits() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(Some("/p/a.rs".into()), Rope::from_str("one\n")));
        state.open_doc_tab(doc);
        let text = Target::Char { view: state.active_tab_id().unwrap(), pos: 0 };
        state.menu_opened(text.clone(), false, &w);
        for (is_read_only, offered) in [(false, Offer::Yes), (true, Offer::Never)] {
            state.docs[doc].read_only = is_read_only;
            for command in [Command::Cut, Command::Paste, Command::ToggleComment] {
                assert_eq!(offers(&state, command.clone(), &text), offered, "{command:?}");
            }
            assert_eq!(offers(&state, Command::Copy, &text), Offer::Yes);
        }
    }

    /// Of several tabs, those that are not saved are saved, and the rest let be.
    #[test]
    fn saving_several_tabs_saves_what_is_not_saved() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        for name in ["a", "b"] {
            let doc = state.docs.insert(Document::new(Some(format!("/p/{name}.unknown").into()), Rope::from_str("one\n")));
            state.open_doc_tab(doc);
        }
        state.apply(Action::NewFile, &w);
        let ids: Vec<TabId> = state.win().tabs.iter().map(|tab| tab.id).collect();
        let tabs = Target::Tabs(ids.clone());
        assert_eq!(offers(&state, Command::Save, &tabs), Offer::NotNow, "all of it is saved");
        let saves = |state: &AppState| match Command::Save.to_action_for(state, &tabs) {
            Some(Action::Each(each)) => each.iter().map(|action| if let Action::SaveTab { index, .. } = action { *index } else { panic!("another action") }).collect::<Vec<_>>(),
            _ => panic!("nothing to do"),
        };
        for (at, meant) in [(1, vec![1]), (2, vec![1, 2])] {
            state.apply(Action::Edit { tab: ids[at], op: EditOp::Insert("x".into()) }, &w);
            assert_eq!(offers(&state, Command::Save, &tabs), Offer::Yes);
            assert_eq!(saves(&state), meant);
        }
    }

    /// A buffer that was never saved has no file to go back to, and no server or
    /// repository to ask about it.
    #[test]
    fn a_buffer_without_a_file_is_offered_nothing_about_one() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let view = state.active_tab_id().unwrap();
        let (text, tab) = (Target::Char { view, pos: 0 }, Target::Tab(0));
        state.menu_opened(text.clone(), true, &w);
        assert_eq!(offers(&state, Command::Reload, &tab), Offer::Never);
        assert_eq!(offers(&state, Command::Format, &text), Offer::Never);
        for command in [Command::Goto { kind: Ask::Definition }, Command::RenameSymbol, Command::CodeActions, Command::Git(Op::Add), Command::Git(Op::Clone(String::new())), Command::ShowProblems, Command::Reveal, Command::CompareWithDisk] {
            assert!(command.to_action_for(&state, &text).is_none(), "{command:?}");
        }
        // By name they are about no file, and stay.
        for command in [Command::Git(Op::Clone(String::new())), Command::ShowProblems] {
            assert!(command.to_action(&state).is_some(), "{command:?}");
        }
        for command in [Command::Save, Command::SaveAs, Command::CloseTab] {
            assert_eq!(offers(&state, command, &tab), Offer::Yes);
        }
        for command in [Command::Cut, Command::Copy, Command::SelectAll] {
            assert_eq!(offers(&state, command, &text), Offer::NotNow);
        }
        state.apply(Action::Edit { tab: view, op: EditOp::Insert("x".into()) }, &w);
        assert_eq!(offers(&state, Command::Copy, &text), Offer::Yes);
        assert_eq!(offers(&state, Command::Reload, &tab), Offer::Never);

        // What git said has no file either, and can be asked for again.
        let repo = Repo { root: "/p".into(), rel: Vec::new() };
        let doc = state.views[&view].doc;
        state.docs[doc].git = Some(Box::new(Op::Status.plan(&repo, &state.git_settings)));
        assert_eq!(offers(&state, Command::Reload, &tab), Offer::Yes);
    }

    /// What a server says it does not do is left out, and nothing is before it
    /// has said.
    #[test]
    fn a_row_is_left_out_when_the_server_does_not_answer_it() {
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(Some("/p/a.rs".into()), Rope::from_str("fn a() {}\n")));
        state.docs[doc].language = Language::Rust;
        state.open_doc_tab(doc);
        let view = state.active_tab_id().unwrap();
        let text = Target::Char { view, pos: 3 };
        let asks = [Command::Goto { kind: Ask::Declaration }, Command::RenameSymbol];
        for command in &asks {
            assert_eq!(offers(&state, command.clone(), &text), Offer::Yes);
        }
        let able = crate::workers::lsp::Abilities { declines: vec![Ask::Declaration, Ask::Naming], ..Default::default() };
        state.able.insert(state.served(view).remove(0), std::sync::Arc::new(able));
        for command in asks {
            assert_eq!(offers(&state, command, &text), Offer::Never);
        }
        assert_eq!(offers(&state, Command::Goto { kind: Ask::Definition }, &text), Offer::Yes);
    }

    /// The disk is asked once a menu, and git only when a row that turns on it
    /// is drawn.
    #[test]
    fn git_is_asked_once_for_a_whole_menu() {
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let target = Target::Paths(vec!["/p/a".into()]);
        let git = |op: Op| Command::Git(op);
        state.menu_opened(target.clone(), true, &w);
        let request = state.menu.as_ref().unwrap().request;
        // Not known yet, and what makes a repository needs none.
        assert_eq!(offers(&state, git(Op::Status), &target), Offer::NotNow);
        assert_eq!(offers(&state, git(Op::Init), &target), Offer::Yes);

        state.menu_repos(request, Vec::new());
        assert_eq!(offers(&state, git(Op::Status), &target), Offer::Never);

        state.menu_repos(request, vec![Repo { root: "/p".into(), rel: vec!["a".into()] }]);
        let add = git(Op::Add).to_action_for(&state, &target).unwrap();
        assert_eq!(state.offers(&add, state.menu.as_ref()), Offer::Yes, "until git says otherwise");
        assert!(state.menu_wants_git(&add));
        assert!(!state.menu_wants_git(&git(Op::Push).to_action_for(&state, &target).unwrap()));
        state.menu_asks_git(&w);
        assert!(!state.menu_wants_git(&add));

        // An answer for a menu that is gone is nobody's.
        state.menu_standing(request + 1, Standing { is_clean: true, ..Default::default() });
        assert_eq!(offers(&state, git(Op::Add), &target), Offer::Yes);
        state.menu_standing(request, Standing { is_clean: true, ..Default::default() });
        assert_eq!(offers(&state, git(Op::Add), &target), Offer::NotNow);
        assert_eq!(offers(&state, git(Op::Status), &target), Offer::Yes);
        drop(rx);
    }
}
