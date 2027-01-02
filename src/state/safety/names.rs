//! What is known of a file goes with it when it moves, and what was typed is
//! found again by whichever name it is asked for.

use super::*;

fn mv(state: &mut AppState, w: &Workers, from: &Path, to: &Path) {
    state.apply(Action::PathMoved { from: from.to_path_buf(), to: to.to_path_buf() }, w);
}

/// A file named at launch that was never saved has the text it was left with.
#[test]
fn a_file_never_saved_is_named_again_and_has_its_text() {
    let (w, rx) = Workers::new();
    let mut state = AppState::default();
    let path = crate::disk::real(crate::testing::temp_root()).unwrap().join("never-saved.rs");
    let unsaved = session::TabSession { path: Some(path.clone()), text: Some("fn pear() {}\n".into()), ..Default::default() };
    state.restore_unsaved(Session { tabs: vec![unsaved], ..Default::default() }, &w);
    state.open_named(&crate::launch::Named { path: path.clone(), what: crate::launch::What::Missing, place: Some((1, 4)) }, &w);
    settle(&mut state, &w, &rx);
    let texts: Vec<_> = state.docs.values().map(|doc| (doc.path.clone(), doc.text.to_string())).collect();
    assert_eq!(texts, [(Some(path.clone()), "fn pear() {}\n".into())]);
    assert!(state.docs[state.doc_by_path(&path).unwrap()].is_dirty());
    assert_eq!(state.win().tabs.len(), 1);
    assert_eq!(state.views[&view_of(&state, &path)].cursor(), 3);
}

/// Text kept for a file by another of its names is not let go of because the
/// file is open already.
#[test]
fn text_kept_under_another_name_of_an_open_file_is_kept() {
    let (mut state, w, _rx, paths) = opened(&[("named-twice.txt", b"on disk\n")]);
    let other = temp_path("named-twice-link.txt");
    state.opening.insert(other.clone(), vec![state.window]);
    state.restoring.insert(other.clone(), Unsaved { text: "typed\n".into(), disk: None });
    state.apply(Action::PathFound { asked: other, path: paths[0].clone(), folder: false, elsewhere: false }, &w);
    let mut texts: Vec<_> = state.docs.values().map(|doc| doc.text.to_string()).collect();
    texts.sort();
    assert_eq!(texts, ["on disk\n", "typed\n"]);
}

/// The undo history kept on disk is found by a file that moved before anybody
/// asked for it.
#[test]
fn a_history_not_read_yet_moves_with_its_file() {
    let (mut state, w, _rx, paths) = opened(&[("history.txt", b"now\n")]);
    let (from, to) = (paths[0].clone(), temp_path("history-moved.txt"));
    mv(&mut state, &w, &from, &to);
    let doc = state.doc_by_path(&to).unwrap();
    let step = history::Transaction::new(history::Carets::Nobodys, vec![document::Edit { start: 0, removed: "was".into(), inserted: "now".into() }]);
    let mut store = crate::user::undo::Store::default();
    let stamp = crate::user::undo::Stamp::of(4, false, state.docs[doc].disk);
    store.insert(from, crate::user::undo::Entry { stamp, undo: vec![step], redo: Vec::new() });
    state.apply(Action::UndoHistoryLoaded(Box::new(store)), &w);
    assert!(state.claim_history(doc, 4), "it is under the name the file has now");
}

/// Every other thing kept by the name of a file or folder has the new one.
#[test]
fn everything_named_after_a_folder_moves_with_it() {
    let (mut state, w, _rx, paths) = opened(&[("asked.txt", b"text\n")]);
    let (from, to) = (PathBuf::from("/orchard/old"), PathBuf::from("/orchard/new"));
    let (was, now) = (from.join("pear.rs"), to.join("pear.rs"));
    let tab = view_of(&state, &paths[0]);
    let doc = state.views[&tab].doc;
    let repo = |root: &Path| crate::git::Repo { root: root.to_path_buf(), rel: vec!["pear.rs".into()] };

    state.docs[doc].commit = Some(Box::new(crate::git::Pending { op: crate::git::Op::Status, paths: vec![was.clone()] }));
    state.docs[doc].git = Some(Box::new(crate::git::Op::Status.plan(&repo(&from), &state.git_settings)));
    let git = session::GitSession { op: "git_status".into(), root: PathBuf::from("/orchard"), rel: vec!["old/pear.rs".into()] };
    state.win_mut().closed.push(session::ClosedSession { git: Some(git), ..Default::default() });
    state.win_mut().last_dir = Some(from.clone());
    state.start_find(vec![from.clone()], &w);
    let mut config = (*state.language_tool).clone();
    config.skipped_files = vec![was.display().to_string(), "/elsewhere/old/pear.rs".into()];
    state.language_tool = std::sync::Arc::new(config);
    state.senders.insert(was.clone(), from.clone());
    state.ask(dialog::Dialog::confirm("t", "m", dialog::Button::new("Reload", Action::ReloadPath(was.clone()))));

    mv(&mut state, &w, &from, &to);

    assert_eq!(state.docs[doc].commit.as_ref().unwrap().paths, std::slice::from_ref(&now));
    assert_eq!(state.docs[doc].git.as_ref().unwrap().root, to);
    let closed = state.windows.iter().find_map(|win| win.closed.last()?.git.clone()).unwrap();
    assert_eq!((closed.root, closed.rel), (PathBuf::from("/orchard"), vec!["new/pear.rs".to_string()]));
    assert_eq!(state.win().last_dir, Some(to.clone()));
    assert!(state.shelves.values().filter_map(|shelf| shelf.find()).any(|find| find.roots == [to.clone()]));
    assert_eq!(state.language_tool.skipped_files, [now.display().to_string(), "/elsewhere/old/pear.rs".into()]);
    assert_eq!(state.senders.get(&now), Some(&to));
    let dialog = state.win().dialog.as_ref().unwrap();
    assert!(matches!(&dialog.buttons[0].action, Some(Action::ReloadPath(path)) if *path == now));
}

/// A file that moves while it is being opened opens where it went, with the
/// text the session kept for it, and the old name is never seen again.
#[test]
fn a_file_that_moves_on_its_way_in_opens_under_its_new_name() {
    let (w, rx) = Workers::new();
    let mut state = AppState::default();
    let from = crate::disk::real(crate::testing::temp_root()).unwrap().join("on-its-way.txt");
    let to = from.with_file_name("on-its-way-moved.txt");
    std::fs::write(&from, "on disk\n").unwrap();
    state.apply(Action::RestoreBuffer { path: Some(from.clone()), text: "typed\n".into(), disk: None }, &w);
    std::fs::rename(&from, &to).unwrap();
    mv(&mut state, &w, &from, &to);
    settle(&mut state, &w, &rx);
    let texts: Vec<_> = state.docs.values().map(|doc| (doc.path.clone(), doc.text.to_string())).collect();
    assert_eq!(texts, [(Some(to), "typed\n".into())]);
    assert!(state.opening.is_empty() && state.restoring.is_empty() && state.left.is_empty());
}

/// The list of folders to work in has a renamed one under its new name.
#[test]
fn a_renamed_folder_stays_on_the_list() {
    let (w, rx) = Workers::new();
    let mut state = AppState::default();
    let (from, to) = (temp_path("listed"), temp_path("listed-renamed"));
    state.remember_folder(from.clone(), &w);
    until(&mut state, &w, &rx, "the list", |state| state.folders.contains(&from));
    mv(&mut state, &w, &from, &to);
    until(&mut state, &w, &rx, "the new name", |state| state.folders.contains(&to) && !state.folders.contains(&from));
    assert!(crate::user::folders::load(&[]).0.contains(&to), "and in the file");
}

/// One on the list is not written again, and one made where a renamed one was is
/// on it with the renamed one.
#[test]
fn a_folder_on_the_list_is_remembered_once() {
    let (w, rx) = Workers::new();
    let mut state = AppState::default();
    let (from, to) = (temp_path("remembered"), temp_path("remembered-renamed"));
    let patience = std::time::Duration::from_secs(10);
    state.remember_folder(from.clone(), &w);
    until(&mut state, &w, &rx, "the list", |state| state.folders.contains(&from));
    assert!(w.writes.flush(patience));
    rx.try_iter().for_each(drop);
    state.remember_folder(from.clone(), &w);
    assert!(w.writes.flush(patience));
    assert!(!rx.try_iter().any(|action| matches!(action, Action::FolderRemembered(_))), "nothing to write");

    mv(&mut state, &w, &from, &to);
    state.remember_folder(from.clone(), &w);
    assert!(w.writes.flush(patience));
    let (listed, _) = crate::user::folders::load(&[]);
    assert!(listed.contains(&from) && listed.contains(&to), "{listed:?}");
}

/// A folder renamed again and again is on the list by its last name, in whatever
/// order there are threads for it.
#[test]
fn a_folder_renamed_several_times_at_once_has_its_last_name() {
    let (w, rx) = Workers::new();
    let mut state = AppState::default();
    let names: Vec<_> = (0..30).map(|n| temp_path(&format!("hop-{n}"))).collect();
    state.remember_folder(names[0].clone(), &w);
    for pair in names.windows(2) {
        state.folder_moved(&pair[0], &pair[1], &w);
    }
    let last = names.last().unwrap();
    until(&mut state, &w, &rx, "the last name", |state| state.folders.contains(last));
    assert!(!state.folders.iter().any(|folder| names[..names.len() - 1].contains(folder)));
}

/// Reopening a tab whose file is open already leaves nothing for the next time
/// that file is opened.
#[test]
fn reopening_what_is_open_waits_for_nothing() {
    let (mut state, w, rx, paths) = opened(&[("reopened.txt", b"a\nb\nc\n"), ("beside.txt", b"\n")]);
    let index = state.win().tabs.iter().position(|tab| tab.id == view_of(&state, &paths[0])).unwrap();
    state.apply(Action::CloseTab(index), &w);
    state.apply(Action::OpenPath(paths[0].clone()), &w);
    until(&mut state, &w, &rx, "the file", |state| state.doc_by_path(&paths[0]).is_some());
    state.apply(Action::ReopenClosedTab, &w);
    assert!(state.reopening.is_empty());
}

/// Two files of one name each have a tab for what the disk has against them.
#[test]
fn two_files_of_one_name_have_two_diffs() {
    let (w, rx) = Workers::new();
    let mut state = AppState::default();
    let paths = ["one", "two"].map(|name| {
        let folder = temp_path(name);
        std::fs::create_dir_all(&folder).unwrap();
        let path = crate::disk::real(&folder).unwrap().join("same.rs");
        std::fs::write(&path, name).unwrap();
        state.apply(Action::OpenPath(path.clone()), &w);
        path
    });
    until(&mut state, &w, &rx, "both", |state| paths.iter().all(|path| state.doc_by_path(path).is_some()));
    for (path, patch) in [(&paths[0], "+first\n"), (&paths[1], "+second\n"), (&paths[0], "+again\n")] {
        state.apply(Action::DiskDiffed { path: path.clone(), patch: Ok(patch.into()) }, &w);
    }
    let mut diffs: Vec<_> = state.docs.values().filter(|doc| doc.path.is_none()).map(|doc| doc.text.to_string()).collect();
    diffs.sort();
    assert_eq!(diffs, ["+again\n", "+second\n"]);
}
