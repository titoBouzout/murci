//! Ways the user's text could be lost or changed without being asked about,
//! each once real. Driven through `apply` and the real workers.

use super::*;
use crate::testing::temp_path;
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
mod on_a_mac;

type Replies = crossbeam_channel::Receiver<Action>;

/// Apply what comes back until `done`, or fail saying what was waited for.
fn until(state: &mut AppState, w: &Workers, rx: &Replies, what: &str, done: impl Fn(&AppState) -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !done(state) {
        assert!(Instant::now() < end, "waited too long for {what}");
        if let Ok(action) = rx.recv_timeout(Duration::from_millis(50)) {
            state.apply(action, w);
        }
        state.sync_doc_watches(w);
    }
}

/// Apply everything until nothing has come for a while.
fn settle(state: &mut AppState, w: &Workers, rx: &Replies) {
    state.sync_doc_watches(w);
    while let Ok(action) = rx.recv_timeout(Duration::from_millis(400)) {
        state.apply(action, w);
    }
}

fn opened(texts: &[(&str, &[u8])]) -> (AppState, Workers, Replies, Vec<PathBuf>) {
    let (w, rx) = Workers::new();
    let mut state = AppState::default();
    let mut paths = Vec::new();
    for (name, bytes) in texts {
        let path = temp_path(name);
        std::fs::write(&path, bytes).unwrap();
        let path = crate::disk::real(&path).unwrap();
        state.apply(Action::OpenPath(path.clone()), &w);
        until(&mut state, &w, &rx, "the file", |state| state.doc_by_path(&path).is_some());
        paths.push(path);
    }
    (state, w, rx, paths)
}

fn view_of(state: &AppState, path: &Path) -> TabId {
    let doc = state.doc_by_path(path).unwrap();
    *state.views.iter().find(|(_, view)| view.doc == doc).unwrap().0
}

fn type_in(state: &mut AppState, w: &Workers, tab: TabId, text: &str) {
    state.apply(Action::Edit { tab, op: EditOp::Insert(text.into()) }, w);
}

fn save(state: &mut AppState, w: &Workers) {
    let index = state.win().active_tab.unwrap();
    state.apply(Action::SaveTab { index, format: false }, w);
}

mod bounds;
mod names;

#[test]
fn a_file_that_is_not_utf8_is_saved_in_what_it_was_written_in() {
    let (mut state, w, rx, paths) = opened(&[("latin", b"caf\xe9 na\xefve\n")]);
    let tab = view_of(&state, &paths[0]);
    assert_eq!(state.doc_of(tab).unwrap().text.to_string(), "café naïve\n");
    type_in(&mut state, &w, tab, "x");
    save(&mut state, &w);
    until(&mut state, &w, &rx, "the save", |state| state.saving.is_empty());
    assert_eq!(std::fs::read(&paths[0]).unwrap(), b"xcaf\xe9 na\xefve\n");
}

#[test]
fn quitting_keeps_every_unsaved_tab_and_asks_about_what_it_cannot() {
    let (w, _rx) = Workers::new();
    let mut state = AppState::default();
    const TABS: usize = 70;
    for i in 0..TABS {
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        type_in(&mut state, &w, tab, &format!("work {i}"));
    }
    let unsaved = |state: &AppState| state.session().tabs.iter().filter(|tab| tab.text.is_some()).count();
    assert!(unsaved(&state) >= TABS);

    let tab = state.active_tab_id().unwrap();
    type_in(&mut state, &w, tab, &"x".repeat(session::MAX_UNSAVED + 1));
    let is_kept = |state: &AppState| state.session().tabs.iter().any(|tab| tab.text.as_ref().is_some_and(|text| text.len_bytes() > session::MAX_UNSAVED));
    assert!(!is_kept(&state));
    state.is_ended = true;
    assert!(is_kept(&state), "nobody can be asked while the system ends it");
    state.is_ended = false;
    for leave in [Action::Quit, Action::CloseWindow(state.win().id)] {
        state.apply(leave, &w);
        assert!(!state.should_quit && state.win().dialog.is_some());
        state.apply(Action::AnswerDialog(1), &w);
        assert!(!state.should_quit, "cancelled");
    }
    state.apply(Action::Quit, &w);
    state.apply(Action::AnswerDialog(0), &w);
    assert!(state.should_quit);
}

#[test]
fn every_tab_of_a_session_comes_back_in_its_place() {
    let names: Vec<String> = (0..70).map(|i| format!("many-{i}")).collect();
    let texts: Vec<(&str, &[u8])> = names.iter().map(|name| (name.as_str(), b"a\n".as_slice())).collect();
    let (mut state, w, _rx, paths) = opened(&texts);
    let last = view_of(&state, paths.last().unwrap());
    type_in(&mut state, &w, last, "mine ");
    let session = state.session();
    assert_eq!(session.tabs.len(), paths.len());

    let (w, rx) = Workers::new();
    let mut back = AppState::default();
    back.restore_session(session, &w);
    until(&mut back, &w, &rx, "the tabs", |state| state.opening.is_empty());
    let order: Vec<PathBuf> =
        back.win().tabs.iter().map(|tab| back.docs[back.views[&tab.id].doc].path.clone().unwrap()).collect();
    assert_eq!(order, paths);
    let last = back.doc_by_path(paths.last().unwrap()).unwrap();
    assert_eq!(back.docs[last].text.to_string(), "mine a\n");
    assert!(back.docs[last].is_dirty());
}

#[test]
fn closing_every_tab_asks_about_the_ones_with_work_in_them() {
    let (mut state, w, rx, paths) = opened(&[("all-a", b"a\n"), ("all-b", b"b\n")]);
    let tab = view_of(&state, &paths[1]);
    type_in(&mut state, &w, tab, "mine ");
    state.apply(Action::CloseAllTabs, &w);
    assert_eq!(state.win().tabs.len(), 2);
    assert_eq!(state.win().dialog.as_ref().unwrap().paths.len(), 1);
    state.apply(Action::AnswerDialog(2), &w);
    assert_eq!(state.win().tabs.len(), 2, "cancelled");
    state.apply(Action::CloseAllTabs, &w);
    state.apply(Action::AnswerDialog(0), &w);
    until(&mut state, &w, &rx, "the tabs", |state| state.win().tabs.is_empty());
    assert_eq!(std::fs::read_to_string(&paths[1]).unwrap(), "mine b\n");
}

#[test]
fn every_file_changed_under_a_buffer_is_asked_about() {
    let (mut state, w, rx, paths) = opened(&[("two-a", b"a\n"), ("two-b", b"b\n")]);
    for path in &paths {
        let tab = view_of(&state, path);
        type_in(&mut state, &w, tab, "mine");
        std::fs::write(path, "theirs\n").unwrap();
    }
    state.apply(Action::FsChanged(paths.iter().map(|path| (path.clone(), crate::workers::lsp::Touch::Changed)).collect()), &w);
    until(&mut state, &w, &rx, "both changes", |state| state.conflicts.len() == 2);
    state.ask_about_disk(&w);
    let asks = |state: &AppState, path: &Path| state.win().dialog.as_ref().is_some_and(|dialog| dialog.about_a_change_on_disk(path));
    let keep = |state: &mut AppState| {
        let cancel = state.win().dialog.as_ref().unwrap().cancel;
        state.apply(Action::AnswerDialog(cancel), &w);
        state.ask_about_disk(&w);
    };
    // The one in front, and only it.
    assert_eq!(state.win().active_tab, Some(1));
    assert!(asks(&state, &paths[1]));
    keep(&mut state);
    assert!(state.win().dialog.is_none(), "asked about a file that is not in front");
    assert_eq!(state.conflicts.len(), 1);
    // The other, when it is gone to.
    state.apply(Action::SelectTab(0), &w);
    state.ask_about_disk(&w);
    assert!(asks(&state, &paths[0]));
    keep(&mut state);
    assert!(state.conflicts.is_empty() && state.win().dialog.is_none());
}

/// A change waiting to be asked about is not written over meanwhile, by a save
/// of every tab or by the one a closing tab is asked about.
#[test]
fn a_change_not_asked_about_yet_is_not_saved_over() {
    let (mut state, w, rx, paths) = opened(&[("behind", b"a\n"), ("front", b"b\n")]);
    let tab = view_of(&state, &paths[0]);
    type_in(&mut state, &w, tab, "mine");
    std::fs::write(&paths[0], "theirs\n").unwrap();
    state.apply(Action::FsChanged(vec![(paths[0].clone(), crate::workers::lsp::Touch::Changed)]), &w);
    until(&mut state, &w, &rx, "the change", |state| !state.conflicts.is_empty());
    for saving in [Action::SaveAllTabs, Action::SaveAndCloseView(tab)] {
        assert!(!state.ask_about_disk(&w));
        state.apply(saving, &w);
        state.ask_about_disk(&w);
        assert_eq!(state.active_tab_id(), Some(tab));
        assert!(state.win().dialog.as_ref().is_some_and(|dialog| dialog.about_a_change_on_disk(&paths[0])));
        settle(&mut state, &w, &rx);
        assert_eq!(std::fs::read_to_string(&paths[0]).unwrap(), "theirs\n");
        // Put aside unanswered, as a window that closes does.
        state.win_mut().dialog = None;
        state.win_mut().active_tab = Some(1);
    }
    state.apply(Action::SelectTab(0), &w);
    state.ask_about_disk(&w);
    let cancel = state.win().dialog.as_ref().unwrap().cancel;
    state.apply(Action::AnswerDialog(cancel), &w);
    save(&mut state, &w);
    until(&mut state, &w, &rx, "the save", |state| state.saving.is_empty());
    assert_eq!(std::fs::read_to_string(&paths[0]).unwrap(), "minea\n");
}

#[test]
fn two_saves_in_flight_are_two_answers() {
    let (mut state, w, rx, paths) = opened(&[("twice", b"one\n")]);
    let tab = view_of(&state, &paths[0]);
    for text in ["a", "b"] {
        type_in(&mut state, &w, tab, text);
        save(&mut state, &w);
    }
    type_in(&mut state, &w, tab, "c");
    until(&mut state, &w, &rx, "both saves", |state| state.saving.is_empty());
    settle(&mut state, &w, &rx);
    let disk = std::fs::read_to_string(&paths[0]).unwrap();
    assert_eq!(disk, "abone\n");
    let doc = state.doc_of(tab).unwrap();
    assert_eq!(doc.disk, Some(crate::workers::fs::mark(&disk)));
    assert!(doc.is_dirty() && state.win().dialog.is_none());
}

/// As with a disk taken out and put back. One that comes back as another is asked about.
#[test]
fn a_file_that_comes_back_as_it_was_is_no_question() {
    for (text, asks) in [("text\n", false), ("another\n", true)] {
        let (mut state, w, rx, paths) = opened(&[("back", b"text\n")]);
        let tab = view_of(&state, &paths[0]);
        type_in(&mut state, &w, tab, "mine ");
        settle(&mut state, &w, &rx);
        let doc = state.views[&tab].doc;
        crate::workers::delete::file(&paths[0]).unwrap();
        until(&mut state, &w, &rx, "the file to go", |state| state.docs[doc].gone);
        std::fs::write(&paths[0], text).unwrap();
        until(&mut state, &w, &rx, "the file to come back", |state| !state.docs[doc].gone);
        settle(&mut state, &w, &rx);
        // Its folder and itself are both told of, and each is looked at.
        state.apply(Action::FileDiffers { path: paths[0].clone(), disk: Some(crate::workers::fs::mark(text)) }, &w);
        assert_eq!(state.conflicts.contains(&paths[0]), asks);
        assert_eq!(state.docs[doc].text, "mine text\n");
    }
}

#[test]
fn a_backup_made_by_renaming_does_not_take_the_tab() {
    let (mut state, w, rx, paths) = opened(&[("emacs", b"old\n")]);
    let doc = state.doc_by_path(&paths[0]).unwrap();
    // The folder is watched from a worker: until it is, nothing is heard.
    settle(&mut state, &w, &rx);
    std::fs::rename(&paths[0], format!("{}~", paths[0].display())).unwrap();
    std::fs::write(&paths[0], "new\n").unwrap();
    until(&mut state, &w, &rx, "the new text", |state| state.docs[doc].text == "new\n");
    assert_eq!(state.docs[doc].path.as_deref(), Some(paths[0].as_path()));
}

#[cfg(unix)]
#[test]
fn a_refused_move_leaves_everything_and_a_copied_link_is_a_link() {
    use std::os::unix::fs::PermissionsExt;
    let (w, rx) = Workers::new();
    let finished = |rx: &Replies| loop {
        match rx.recv_timeout(Duration::from_secs(20)).expect("an answer") {
            Action::Status(said) => return Ok(said),
            Action::Error(said) => return Err(said),
            _ => {}
        }
    };
    let from = temp_path("links");
    std::fs::create_dir_all(&from).unwrap();
    std::fs::write(from.join("f"), b"x").unwrap();
    std::os::unix::fs::symlink(".", from.join("loop")).unwrap();
    let to = temp_path("links-copy");
    w.fs.copy(from, to.clone());
    finished(&rx).unwrap();
    assert_eq!(std::fs::read_link(to.join("loop")).unwrap(), Path::new("."));
    assert_eq!(std::fs::read(to.join("f")).unwrap(), b"x");

    let locked = temp_path("locked");
    let from = locked.join("src");
    std::fs::create_dir_all(&from).unwrap();
    std::fs::write(from.join("only"), b"x").unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
    // Root is refused nothing.
    let refused = std::fs::write(locked.join("probe"), b"").is_err();
    let to = temp_path("moved");
    w.fs.rename(from.clone(), to.clone());
    let answer = finished(&rx);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    if refused {
        assert!(answer.is_err());
        assert!(from.join("only").exists() && !to.exists());
    }
}

#[test]
fn a_rule_added_to_an_ignore_file_keeps_the_rest_of_it() {
    let root = temp_path("ignore-repo");
    std::fs::create_dir_all(&root).unwrap();
    std::process::Command::new("git").args(["init", "-q"]).current_dir(&root).status().unwrap();
    std::fs::write(root.join(".gitignore"), b"# caf\xe9\r\nsecret.env\r\n").unwrap();
    let (w, rx) = Workers::new();
    let run = crate::git::Run {
        op: crate::git::Op::Status,
        root: root.clone(),
        rel: vec![],
        title: String::new(),
        steps: vec![crate::git::Step::Ignore(vec!["x.log".into()])],
        syntax: None,
        tab: false,
    };
    crate::workers::git::run(&w.actions, w.fs.quiet(), 1, run, Default::default());
    while !matches!(rx.recv_timeout(Duration::from_secs(20)).expect("an answer"), Action::GitFinished { .. }) {}
    assert_eq!(std::fs::read(root.join(".gitignore")).unwrap(), b"# caf\xe9\r\nsecret.env\r\n/x.log\r\n");
}

#[test]
fn unsaved_work_is_journaled_once_typing_pauses() {
    let (w, _rx) = Workers::new();
    let mut state = AppState::default();
    state.apply(Action::NewFile, &w);
    assert!(matches!(state.journal_due(), Err(None)), "what the start read is on disk");
    let tab = state.active_tab_id().unwrap();
    type_in(&mut state, &w, tab, "work");
    assert!(matches!(state.journal_due(), Err(Some(_))), "still typing");
    let long_ago = Instant::now().checked_sub(Duration::from_secs(3)).unwrap();
    state.journal.moved = Some((long_ago, long_ago));
    let Ok(session) = state.journal_due() else { panic!("due") };
    assert!(session.tabs.iter().any(|tab| tab.text.as_ref().is_some_and(|text| text == "work")));
    assert!(matches!(state.journal_due(), Err(None)), "written once");
}

/// The tabs opened and closed since the start are not only written on leaving.
#[test]
fn the_tabs_there_are_go_in_the_journal() {
    let (mut state, w, _rx, _paths) = opened(&[("one", b"1\n"), ("two", b"2\n")]);
    assert!(matches!(state.journal_due(), Err(None)), "what the start read is on disk already");
    let was = state.win().tabs.len();
    state.apply(Action::CloseTab(0), &w);
    assert_eq!(state.win().tabs.len(), was - 1);
    assert!(matches!(state.journal_due(), Err(Some(_))), "written once it has been still");
}

/// A launch that names its own files still brings back text that is only in
/// the session it did not ask for: the next exit writes over that session.
#[test]
fn unsaved_text_survives_a_launch_with_arguments() {
    let (w, _rx) = Workers::new();
    let unsaved = session::TabSession { text: Some("mine".into()), ..Default::default() };
    let file = session::TabSession { path: Some("/nowhere/at/all".into()), ..Default::default() };
    let window = session::WindowSession { tabs: vec![unsaved.clone()], ..Default::default() };
    let session = Session { tabs: vec![file, unsaved], windows: vec![window], ..Default::default() };
    let mut state = AppState::default();
    state.restore_unsaved(session, &w);
    let texts: Vec<String> = state.docs.values().map(|doc| doc.text.to_string()).collect();
    assert_eq!(texts, ["mine", "mine"]);
}

#[test]
fn a_file_of_answers_with_a_mistake_in_it_is_never_written_over() {
    use crate::user::git::Git;
    let path = temp_path("answers.json");
    let save = |git: &Git| {
        crate::user::save_answers("git.json", Some(path.clone()), git, &Git::default(), crate::user::git::DOCS, |text| {
            crate::user::jsonc::from_str(text).unwrap_or_default()
        })
    };
    let broken = "{ \"push\": [\"push\"] \"pull\": [\"pull\"] }";
    std::fs::write(&path, broken).unwrap();
    let mut git = Git { status: vec!["status".into(), "-s".into()], ..Default::default() };
    assert!(save(&git).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);

    // And in one that parses, only what changed does.
    let mine = "{\n  // mine\n  \"push\": [\"push\", \"origin\"], // why\n  \"odd\": 1\n}\n";
    std::fs::write(&path, mine).unwrap();
    git.push = vec!["push".into(), "origin".into()];
    let text = save(&git).unwrap();
    assert!(text.starts_with("{\n  // mine\n  \"push\": [\"push\", \"origin\"], // why\n  \"odd\": 1,"), "{text}");
    assert!(text.contains("\"status\": [\"status\",\"-s\"]"), "{text}");
}

#[test]
fn a_paste_ends_its_lines_the_way_the_file_does() {
    let (mut state, w, _rx, paths) = opened(&[("crlf", b"a\r\nlast")]);
    let tab = view_of(&state, &paths[0]);
    state.apply(Action::Edit { tab, op: EditOp::Paste("x\ny\n".into()) }, &w);
    assert_eq!(state.doc_of(tab).unwrap().text.to_string(), "x\r\ny\r\na\r\nlast");
    state.apply(Action::MoveCursor { tab, motion: Motion::DocEnd, extend: false }, &w);
    state.apply(Action::Edit { tab, op: EditOp::DuplicateLines }, &w);
    assert_eq!(state.doc_of(tab).unwrap().text.to_string(), "x\r\ny\r\na\r\nlast\r\nlast");
}

/// A line is what a language server calls one.
#[test]
fn only_a_line_break_ends_a_line() {
    let doc = Document::new(None, Rope::from_str("a\n\u{c}\u{b}\u{85}b\u{2028}c\nd\n"));
    let at = doc.text.chars().position(|c| c == 'd').unwrap();
    assert_eq!(doc.lsp_position(at), (2, 0));
}

#[test]
fn a_file_named_and_not_there_is_a_buffer_that_makes_it() {
    let (w, rx) = Workers::new();
    let mut state = AppState::default();
    let path = temp_path("not-there-yet");
    state.open_named(&crate::launch::Named::of(path.clone()), &w);
    let tab = view_of(&state, &path);
    type_in(&mut state, &w, tab, "made");
    save(&mut state, &w);
    until(&mut state, &w, &rx, "the save", |state| state.saving.is_empty());
    assert!(std::fs::read_to_string(&path).unwrap().starts_with("made"));
}

#[test]
fn a_syntax_and_an_indent_chosen_by_hand_come_back() {
    let (mut state, w, _rx, paths) = opened(&[("chosen", b"x\n")]);
    let view = view_of(&state, &paths[0]);
    assert!(state.session().tabs[0].syntax.is_none(), "found out, not chosen");
    state.apply(Action::SetSyntax(Some("Python".into())), &w);
    state.apply(Action::SetIndentTabs { view, tabs: true }, &w);
    let session = state.session();
    let (w, rx) = Workers::new();
    let mut state = AppState::default();
    state.apply(Action::RestoreSession(Box::new(session)), &w);
    until(&mut state, &w, &rx, "the file", |state| state.doc_by_path(&paths[0]).is_some());
    let doc = &state.docs[state.doc_by_path(&paths[0]).unwrap()];
    assert_eq!((doc.syntax_choice.as_deref(), doc.chosen.indent.tabs), (Some("Python"), Some(true)));
}

/// Turned into UTF-8 while the editor was closed, unless somebody said how it is
/// to be read.
#[test]
fn a_file_turned_into_utf8_meanwhile_is_read_as_utf8() {
    for (is_chosen, text, name) in [(false, "café olé\n", None), (true, "cafÃ© olÃ©\n", Some("windows-1252"))] {
        let (mut state, _w, _rx, paths) = opened(&[("latin", b"caf\xe9\n")]);
        let doc = state.doc_by_path(&paths[0]).unwrap();
        assert_eq!(state.docs[doc].encoding.map(|enc| enc.name()), Some("windows-1252"));
        state.docs[doc].chosen.encoding = is_chosen;
        let session = state.session();
        std::fs::write(&paths[0], "café olé\n").unwrap();
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::RestoreSession(Box::new(session)), &w);
        until(&mut state, &w, &rx, "the file", |state| state.doc_by_path(&paths[0]).is_some());
        let doc = &state.docs[state.doc_by_path(&paths[0]).unwrap()];
        assert_eq!((doc.text.to_string().as_str(), doc.encoding.map(|enc| enc.name()), doc.chosen.encoding), (text, name, is_chosen));
    }
}

#[test]
fn a_width_chosen_for_a_file_that_has_one_is_its_own_and_comes_back() {
    let (mut state, w, _rx, paths) = opened(&[("narrow", b"a:\n  b:\n    c\n"), ("flat", b"x\n")]);
    let everywhere = state.settings().tab_width;
    let width = |state: &AppState, n: usize| state.tab_width(&state.docs[state.doc_by_path(&paths[n]).unwrap()]);
    assert_eq!(width(&state, 0), 2);
    let view = view_of(&state, &paths[0]);
    state.apply(Action::SetTabWidth { view: Some(view), width: 3 }, &w);
    assert_eq!((width(&state, 0), width(&state, 1)), (3, everywhere));
    let session = state.session();
    // One that says nothing has only the preference to change.
    let view = view_of(&state, &paths[1]);
    state.apply(Action::SetTabWidth { view: Some(view), width: 8 }, &w);
    assert_eq!((width(&state, 0), state.settings().tab_width), (3, 8));

    let (w, rx) = Workers::new();
    let mut state = AppState::default();
    state.apply(Action::RestoreSession(Box::new(session)), &w);
    until(&mut state, &w, &rx, "the file", |state| state.doc_by_path(&paths[0]).is_some());
    assert_eq!(width(&state, 0), 3);
}

#[test]
fn edits_that_overlap_change_nothing() {
    let (mut state, w, _rx, paths) = opened(&[("overlap", b"abcdef\n")]);
    let doc = state.doc_by_path(&paths[0]).unwrap();
    let edit = |from, to, text: &str| {
        (crate::workers::lsp::Span { line: 0, character: from, end_line: 0, end_character: to }, text.to_string())
    };
    assert!(!state.apply_lsp_edits(doc, &[edit(0, 1, "x"), edit(2, 4, "y"), edit(3, 5, "z")], &w));
    assert_eq!(state.docs[doc].text, "abcdef\n");
    assert!(state.apply_lsp_edits(doc, &[edit(2, 4, "y"), edit(0, 1, "x"), edit(4, 4, "!")], &w));
    assert_eq!(state.docs[doc].text, "xby!ef\n");
    assert!(state.apply_lsp_edits(doc, &[edit(0, 1, "a"), edit(0, 1, "a")], &w));
    assert_eq!(state.docs[doc].text, "aby!ef\n");
}

/// Hovering a name must not be able to end the process.
#[test]
fn an_escape_cut_off_inside_a_character_is_only_text() {
    for line in ["see file:///%a\u{20ac} now", "file:///%\u{20ac}", "a%2", "file:///%"] {
        for column in 0..line.chars().count() {
            let _ = paths::spec_at(line, column);
        }
    }
    let odd = PathBuf::from("/tmp/a b/é%20,:#.txt");
    assert_eq!(paths::of_uri(&paths::file_url(&odd)), Some(odd));
}

/// Chinese, Japanese and Korean arrive composed: the platform is told where
/// the caret is, the text being composed stays out of the buffer, and what is
/// committed goes into it.
#[test]
fn an_input_method_types_into_the_view() {
    let (w, _rx) = Workers::new();
    let mut state = AppState::default();
    state.apply(Action::NewFile, &w);
    let tab = state.active_tab_id().unwrap();
    let ctx = egui::Context::default();
    let frame = |state: &mut AppState, events: Vec<egui::Event>| {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 600.0))),
            focused: true,
            events,
            ..Default::default()
        };
        let mut actions = Vec::new();
        let out = crate::testing::frame(&ctx, raw, |ui| actions = crate::ui::render(state, ui));
        for action in actions {
            state.apply(action, &w);
        }
        out.platform_output.ime
    };
    for _ in 0..3 {
        frame(&mut state, Vec::new());
    }
    let idle = frame(&mut state, Vec::new()).expect("somewhere to compose");
    let preedit = egui::ImeEvent::Preedit { text: "にほん".into(), active_range_chars: None };
    let composing = frame(&mut state, vec![egui::Event::Ime(preedit)]).expect("still somewhere");
    let composing = frame(&mut state, Vec::new()).unwrap_or(composing);
    assert!(composing.cursor_rect.left() > idle.cursor_rect.left(), "the candidates follow what is composed");
    assert_eq!(state.doc_of(tab).unwrap().len_chars(), 0);
    frame(&mut state, vec![egui::Event::Ime(egui::ImeEvent::Commit("日本".into()))]);
    assert_eq!(state.doc_of(tab).unwrap().text, "日本");
    let after = frame(&mut state, Vec::new()).unwrap();
    assert!(after.cursor_rect.width() <= 1.0);

    // The candidates stand at the part being converted.
    let part = |active| egui::Event::Ime(egui::ImeEvent::Preedit { text: "かんじ".into(), active_range_chars: active });
    frame(&mut state, vec![part(Some(1..3))]);
    let converting = frame(&mut state, Vec::new()).unwrap().cursor_rect.left();
    frame(&mut state, vec![part(None)]);
    let whole = frame(&mut state, Vec::new()).unwrap().cursor_rect.left();
    assert!(after.cursor_rect.left() < converting && converting < whole);

    // A press ends it where it was typed, whether or not the input method
    // hands it over too.
    let pos = after.cursor_rect.left_center() - egui::vec2(200.0, 0.0);
    let pos = egui::pos2(pos.x.max(after.cursor_rect.left() - 20.0), pos.y);
    let press = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let pressed = frame(&mut state, vec![egui::Event::PointerMoved(pos), press(true)]).unwrap();
    assert!(pressed.should_interrupt_composition);
    assert_eq!(state.doc_of(tab).unwrap().text, "日本かんじ");
    frame(&mut state, vec![egui::Event::Ime(egui::ImeEvent::Preedit { text: String::new(), active_range_chars: None })]);
    frame(&mut state, vec![egui::Event::Ime(egui::ImeEvent::Commit("かんじ".into())), press(false)]);
    assert_eq!(state.doc_of(tab).unwrap().text, "日本かんじ");
    assert!(state.views[&tab].cursor() < 5, "the press moved the caret");
    frame(&mut state, vec![egui::Event::Ime(egui::ImeEvent::Commit("字".into()))]);
    assert_eq!(state.doc_of(tab).unwrap().len_chars(), 6);
}

/// A run of typing, of Backspace or of Delete is kept as one edit, and undoing
/// it is still the text and the redo it was.
#[test]
fn a_run_of_keys_is_kept_as_one_edit() {
    let (w, _rx) = Workers::new();
    let mut state = AppState::default();
    state.apply(Action::NewFile, &w);
    let tab = state.active_tab_id().unwrap();
    let text = |state: &AppState| state.doc_of(tab).unwrap().text.to_string();
    let steps = |state: &AppState| state.doc_of(tab).unwrap().history.steps().last().unwrap().edits.len();
    for c in ["h", "é", "l", "l", "o"] {
        type_in(&mut state, &w, tab, c);
    }
    assert_eq!(steps(&state), 1);
    state.apply(Action::Undo { tab }, &w);
    assert_eq!(text(&state), "");
    state.apply(Action::Redo { tab }, &w);
    assert_eq!(text(&state), "héllo");
    for _ in 0..3 {
        state.apply(Action::Edit { tab, op: EditOp::Backspace }, &w);
    }
    assert_eq!((text(&state).as_str(), steps(&state)), ("hé", 1));
    state.apply(Action::Undo { tab }, &w);
    assert_eq!(text(&state), "héllo");
}

#[test]
fn a_column_pasted_into_a_crlf_file_lands_a_line_a_caret() {
    let (mut state, w, _rx, paths) = opened(&[("crlf-column", b"a\r\nb\r\n")]);
    let tab = view_of(&state, &paths[0]);
    state.views.get_mut(&tab).unwrap().set_carets(vec![
        Caret::at(0),
        Caret { primary: true, ..Caret::at(3) },
    ]);
    state.apply(Action::Edit { tab, op: EditOp::Paste("1\n2".into()) }, &w);
    assert_eq!(state.doc_of(tab).unwrap().text, "1a\r\n2b\r\n");
}

/// The third way to end a line is one too: the end of it is before the break.
#[test]
fn a_file_that_ends_its_lines_with_cr_has_lines() {
    let (mut state, w, _rx, paths) = opened(&[("old-mac", b"ab\rcd\r")]);
    let tab = view_of(&state, &paths[0]);
    state.apply(Action::MoveCursor { tab, motion: Motion::DocStart, extend: false }, &w);
    state.apply(Action::MoveCursor { tab, motion: Motion::LineEnd, extend: false }, &w);
    type_in(&mut state, &w, tab, "!");
    assert_eq!(state.doc_of(tab).unwrap().text, "ab!\rcd\r");
}

/// Files of a session come back in any order, and one may never come: the tab it
/// was showing is the first in front, and whoever goes to another meanwhile is
/// left there.
#[test]
fn files_still_coming_back_take_nobody_from_their_tab() {
    let [a, b, c] = ["a", "b", "c"].map(|name| temp_path(&format!("coming-back-{name}")));
    let tab = |path: &PathBuf| session::TabSession { path: Some(path.clone()), ..Default::default() };
    let session = Session { tabs: [&a, &b, &c].map(tab).into(), active: Some(1), ..Default::default() };
    let in_front = |state: &AppState| state.doc_of(state.active_tab_id()?)?.path.clone();
    let other = temp_path("coming-back-other");
    // Each with who is in front after it, and a tab gone to by hand before the last.
    for (lands, goes_to, ends) in [
        ([(&b, Some(&b)), (&c, Some(&b)), (&a, Some(&b))], None, &b),
        ([(&a, None), (&c, None), (&b, Some(&b))], None, &b),
        ([(&a, None), (&c, None), (&b, Some(&a))], Some(&a), &a),
        ([(&c, None), (&a, None), (&b, Some(&other))], Some(&other), &other),
    ] {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.restore_session(session.clone(), &w);
        let land = |state: &mut AppState, path: &PathBuf| state.apply(Action::FileLoaded { path: path.clone(), text: "x\n".into(), disk: Some(1) }, &w);
        for (n, (path, front)) in lands.into_iter().enumerate() {
            if let Some(to) = goes_to.filter(|_| n == 2) {
                match state.win().tabs.iter().position(|tab| state.doc_of(tab.id).is_some_and(|doc| doc.path.as_ref() == Some(to))) {
                    Some(index) => state.apply(Action::SelectTab(index), &w),
                    None => {
                        state.apply(Action::OpenPath(to.clone()), &w);
                        land(&mut state, to);
                    }
                }
                assert_eq!(state.on_show(state.win()), [state.active_tab_id().unwrap()], "it is colored and served");
                let session = state.session();
                assert_eq!(session.tabs[session.active.unwrap()].path.as_ref(), Some(to));
            }
            land(&mut state, path);
            assert_eq!(in_front(&state).as_ref(), front, "after {}", path.display());
            assert_eq!(state.win().fronts().count(), usize::from(front.is_some()), "nothing else is shown instead");
        }
        assert_eq!((in_front(&state), state.win().pending_active), (Some(ends.clone()), None));
        let order: Vec<_> = state.win().tabs.iter().filter_map(|tab| state.doc_of(tab.id)?.path.clone()).filter(|path| *path != other).collect();
        assert_eq!(order, [a.clone(), b.clone(), c.clone()]);
    }
}

/// The tab in front last time is asked for before the others, is shown though one
/// made on the spot is there already, and comes back as the view it was.
#[test]
fn the_tab_in_front_last_time_is_the_first_one_shown() {
    let (mut state, w, _rx, paths) = opened(&[("first-one", b"1\n"), ("first-two", b"2\n"), ("first-three", b"3\n")]);
    state.apply(Action::NewFile, &w);
    let blank = state.active_tab_id().unwrap();
    type_in(&mut state, &w, blank, "no file");
    let at = state.win().tabs.iter().position(|tab| tab.id == view_of(&state, &paths[2])).unwrap();
    for is_copy in [false, true] {
        state.apply(if is_copy { Action::CloneTab(at) } else { Action::SelectTab(at) }, &w);
        let wanted = state.win().active_tab;
        let (w, rx) = Workers::new();
        let mut back = AppState::default();
        back.restore_session(state.session(), &w);
        assert_eq!(back.win().active_tab, None, "not the one without a file");
        let mut found = Vec::new();
        while !back.opening.is_empty() {
            let action = rx.recv_timeout(std::time::Duration::from_secs(10)).expect("they are read");
            if let Action::PathFound { path, .. } = &action {
                found.push(path.clone());
            }
            let typed = match &action {
                Action::FileLoaded { path, .. } => *path == paths[2],
                _ => false,
            };
            back.apply(action, &w);
            let Some(front) = back.active_tab_id() else { continue };
            assert_eq!(back.doc_of(front).unwrap().path.as_ref(), Some(&paths[2]), "nothing else before it");
            if typed {
                type_in(&mut back, &w, front, "typed");
            }
        }
        assert_eq!(found[0], paths[2]);
        assert_eq!(back.win().active_tab, wanted);
        assert!(back.doc_of(back.active_tab_id().unwrap()).unwrap().text.to_string().contains("typed"));
    }
}

/// Before any of them is back a new tab is somebody's, and so is one of them
/// closed and asked for again, or asked for while it is on its way.
#[test]
fn what_is_asked_for_while_a_session_comes_back_is_in_front() {
    let [a, b] = ["a", "b"].map(|name| temp_path(&format!("asked-meanwhile-{name}")));
    let tab = |path: &PathBuf| session::TabSession { path: Some(path.clone()), ..Default::default() };
    let session = Session { tabs: [&a, &b].map(tab).into(), active: Some(0), ..Default::default() };
    let land = |state: &mut AppState, w: &Workers, path: &PathBuf| state.apply(Action::FileLoaded { path: path.clone(), text: "x\n".into(), disk: Some(1) }, w);
    let in_front = |state: &AppState| state.doc_of(state.active_tab_id().unwrap()).unwrap().path.clone();

    let (w, _rx) = Workers::new();
    let mut state = AppState::default();
    state.restore_session(session.clone(), &w);
    state.apply(Action::NewFile, &w);
    assert_eq!(state.on_show(state.win()), [state.active_tab_id().unwrap()]);
    land(&mut state, &w, &a);
    land(&mut state, &w, &b);
    assert_eq!(in_front(&state), None, "the new one");

    for is_closed in [true, false] {
        let mut state = AppState::default();
        let mut three = session.clone();
        three.tabs.push(tab(&temp_path("asked-meanwhile-never")));
        state.restore_session(three, &w);
        land(&mut state, &w, &a);
        if is_closed {
            land(&mut state, &w, &b);
            let index = state.win().tabs.iter().position(|tab| state.doc_of(tab.id).unwrap().path.as_ref() == Some(&b)).unwrap();
            state.apply(Action::CloseTab(index), &w);
        }
        assert_eq!(in_front(&state).as_ref(), Some(&a));
        state.apply(Action::OpenPath(b.clone()), &w);
        land(&mut state, &w, &b);
        assert_eq!(in_front(&state).as_ref(), Some(&b), "closed before: {is_closed}");
    }
}

/// Tabs coming back are what the session on the disk says already.
#[test]
fn a_session_just_read_is_not_written_again() {
    let (mut state, w, _rx, _paths) = opened(&[("read-one", b"1\n"), ("read-two", b"2\n"), ("read-three", b"3\n")]);
    // With what a tab may be besides a file: unsaved, pinned, beside, twice.
    let ids: Vec<_> = state.win().tabs.iter().map(|tab| tab.id).collect();
    type_in(&mut state, &w, ids[0], "unsaved");
    state.pin_tabs(&ids[1..2], true);
    state.apply(Action::SplitTabs { tabs: vec![ids[2]], beside: state.win().group(), edge: groups::Edge::Right }, &w);
    state.apply(Action::CloneTab(0), &w);
    state.apply(Action::NewFile, &w);
    let blank = state.active_tab_id().unwrap();
    type_in(&mut state, &w, blank, "nowhere else");
    let session = state.session();
    for is_changed in [false, true] {
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        state.restore_session(session.clone(), &w);
        assert!(state.journal_due().is_err());
        until(&mut state, &w, &rx, "the tabs", |state| state.opening.is_empty());
        if is_changed {
            state.apply(Action::CloseTab(0), &w);
        }
        assert!(matches!(state.journal_due(), Err(Some(_))));
        let long_ago = Instant::now().checked_sub(Duration::from_secs(30)).unwrap();
        state.journal.moved = Some((long_ago, long_ago));
        assert_eq!(state.journal_due().is_ok(), is_changed);
    }
}

/// A session half put back is not written over the whole one: a tab whose disk
/// has not answered is in it as it was, unsaved text and all.
#[test]
fn tabs_still_being_read_are_in_the_session() {
    let (w, rx) = Workers::new();
    let mut state = AppState::default();
    state.apply(Action::NewFile, &w);
    assert!(matches!(state.journal_due(), Err(None)));
    let path = temp_path("still-reading");
    std::fs::write(&path, "x\n").unwrap();
    let unsaved = temp_path("still-reading-unsaved");
    std::fs::write(&unsaved, "x\n").unwrap();
    state.apply(Action::OpenPath(path.clone()), &w);
    state.apply(Action::RestoreBuffer { path: Some(unsaved.clone()), text: "mine".into(), disk: None }, &w);
    let blank = state.active_tab_id().unwrap();
    type_in(&mut state, &w, blank, "work");
    let long_ago = Instant::now().checked_sub(Duration::from_secs(30)).unwrap();
    state.journal.moved = Some((long_ago, long_ago));
    let kept = |session: &Session| {
        let mut tabs: Vec<_> = session.tabs.iter().map(|tab| (tab.path.clone(), tab.text.as_ref().map(|t| t.to_string()))).collect();
        tabs.sort();
        tabs
    };
    let mut wanted = [(None, Some("work".into())), (Some(crate::disk::real(&path).unwrap()), None), (Some(crate::disk::real(&unsaved).unwrap()), Some("mine".into()))];
    wanted.sort();
    let Ok(session) = state.journal_due() else { panic!("due") };
    assert_eq!(kept(&session), wanted, "before they land");
    until(&mut state, &w, &rx, "the files", |state| state.opening.is_empty());
    assert_eq!(kept(&state.session()), wanted, "and after");
}

#[test]
fn what_is_made_again_after_a_delete_is_still_there() {
    let (w, rx) = Workers::new();
    let mut state = AppState::default();
    let folder = temp_path("again");
    // Enough that the deletion is still going when the rest arrives.
    let heavy = folder.join("heavy");
    std::fs::create_dir_all(&heavy).unwrap();
    for n in 0..4000 {
        std::fs::write(heavy.join(n.to_string()), "").unwrap();
    }
    let (file, moved) = (folder.join("file"), folder.join("moved"));
    std::fs::write(&file, "old").unwrap();
    std::fs::write(&moved, "new").unwrap();
    w.fs.remove(vec![heavy, file.clone()], true);
    w.fs.rename(moved.clone(), file.clone());
    until(&mut state, &w, &rx, "the rename", |_| !moved.exists());
    settle(&mut state, &w, &rx);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
}

#[test]
fn a_file_turned_into_utf8_is_read_as_utf8() {
    let (mut state, w, rx, paths) = opened(&[("latin", b"caf\xe9 na\xefve\n")]);
    let tab = view_of(&state, &paths[0]);
    let read = |state: &AppState| {
        let doc = state.doc_of(tab).unwrap();
        (doc.text.to_string(), doc.encoding.map(|enc| enc.name()))
    };
    assert_eq!(read(&state).1, Some("windows-1252"));
    std::fs::write(&paths[0], "café naïve, now in UTF-8\n").unwrap();
    state.apply(Action::FsChanged(vec![(paths[0].clone(), crate::workers::lsp::Touch::Changed)]), &w);
    until(&mut state, &w, &rx, "the reload", |state| read(state).0.contains("now"));
    assert_eq!(read(&state), ("café naïve, now in UTF-8\n".into(), None));

    // Bytes that are both, read the way somebody said: that stands.
    std::fs::write(&paths[0], "é").unwrap();
    let doc = state.doc_by_path(&paths[0]).unwrap();
    state.docs[doc].encoding = Some(encoding_rs::WINDOWS_1252.into());
    state.docs[doc].text = Rope::from_str("Ã©");
    state.docs[doc].disk = None;
    std::fs::write(&paths[0], "éé").unwrap();
    state.apply(Action::FsChanged(vec![(paths[0].clone(), crate::workers::lsp::Touch::Changed)]), &w);
    until(&mut state, &w, &rx, "the reload", |state| read(state).0 != "Ã©");
    assert_eq!(read(&state), ("Ã©Ã©".into(), Some("windows-1252")));
}

#[cfg(unix)]
#[test]
fn a_new_file_named_through_a_link_is_named_as_an_open_one_is() {
    let folder = temp_path("named");
    std::fs::create_dir_all(folder.join("real")).unwrap();
    std::os::unix::fs::symlink(folder.join("real"), folder.join("link")).unwrap();
    let real = crate::disk::real(&folder).unwrap().join("real");
    for (named, is) in [("link/new.txt", "new.txt"), ("link/deep/new.txt", "deep/new.txt")] {
        let crate::launch::Named { path, what: crate::launch::What::Missing, .. } = crate::launch::Named::of(folder.join(named)) else { panic!("it is not there") };
        assert_eq!(path, real.join(is));
    }
}

#[test]
fn a_word_is_letters_not_the_quotes_around_it() {
    let text = Rope::from_str("say “hola” — x_1 e\u{301}a");
    let separators = crate::user::settings::Settings::default().word_separators;
    let word = |c| is_word_char(c, &separators);
    let words: Vec<String> = text.to_string().split(|c| !word(c)).filter(|w| !w.is_empty()).map(String::from).collect();
    assert_eq!(words, ["say", "hola", "x_1", "e\u{301}a"]);
}

/// Splices anywhere, over every kind of line break, against the plain text.
#[test]
fn any_edit_leaves_the_buffer_saying_what_the_text_says() {
    let mut roll = crate::testing::dice(5);
    let letters = ["a", " ", "\r", "\n", "\r\n", "é", "\u{1f600}", "{", "}"];
    for _ in 0..300 {
        let mut doc = Document::new(None, Rope::new());
        let mut plain: Vec<char> = Vec::new();
        for _ in 0..40 {
            let start = roll(plain.len() + 1);
            let end = (start + roll(4)).min(plain.len());
            let inserted: String = (0..roll(4)).map(|_| letters[roll(letters.len())]).collect();
            let before = doc.text.len_lines();
            let edit = Edit { start, removed: plain[start..end].iter().collect(), inserted: inserted.clone() };
            doc.apply_edit(&edit);
            plain.splice(start..end, inserted.chars());
            assert_eq!(doc.text.to_string(), plain.iter().collect::<String>());
            assert!(doc.text.len_lines() + edit.removed.len() + 1 >= before);
            // Every line the edit wrote is one the save would tidy.
            if let document::Touched::Lines(lines) = &doc.touched {
                assert!(lines.windows(2).all(|two| two[0] < two[1]), "{lines:?}");
                assert!(lines.iter().all(|line| *line < doc.text.len_lines()), "{lines:?} of {plain:?}");
            }
        }
    }
}

#[test]
fn a_git_run_finds_its_repository_off_this_thread() {
    let (mut state, w, rx, paths) = opened(&[("no-repository", b"x\n")]);
    // `/tmp`, or wherever the tests write, may itself be in a repository.
    let expected = crate::git::places(&crate::git::Op::Status, &paths).len();
    state.apply(Action::GitRun { op: crate::git::Op::Compare, paths: paths.clone(), confirmed: false }, &w);
    until(&mut state, &w, &rx, "the answer", |state| state.win().status.contains("Compare needs two files"));
    state.apply(Action::GitRun { op: crate::git::Op::Status, paths, confirmed: false }, &w);
    until(&mut state, &w, &rx, "the answer", |state| match expected {
        0 => state.win().status == "no git repository here",
        _ => !state.git_jobs.is_empty(),
    });
}

#[test]
fn a_session_keeps_a_folder_that_is_not_there_and_forgets_one_deleted_in_another() {
    let there = temp_path("there");
    std::fs::create_dir_all(there.join("in")).unwrap();
    let gone = there.join("gone");
    let session = Session {
        tree_roots: vec![there.clone(), gone.clone()],
        open: vec![
            (there.clone(), there.clone()),
            (there.clone(), gone.clone()),
            (there.clone(), there.join("in")),
            (gone.clone(), gone.clone()),
            (gone.clone(), gone.join("in")),
        ],
        last_dir: Some(gone.clone()),
        windows: vec![session::WindowSession { tree_roots: vec![gone.clone()], last_dir: Some(there.clone()), ..Default::default() }],
        ..Default::default()
    };
    let kept = session.without_missing();
    // Its disk may only be unplugged, and what was open in it comes back with it.
    assert_eq!(kept.tree_roots, [there.clone(), gone.clone()]);
    assert_eq!(
        kept.open,
        [(there.clone(), there.clone()), (there.clone(), there.join("in")), (gone.clone(), gone.clone()), (gone.clone(), gone.join("in"))]
    );
    assert_eq!(kept.last_dir, None);
    assert_eq!(kept.windows[0].tree_roots, [gone]);
    assert_eq!(kept.windows[0].last_dir, Some(there));
}

/// A tab whose disk is not there when the editor starts can be reopened when
/// it is, in this session or the next, and is not in the way of the others.
#[test]
fn a_tab_whose_file_cannot_be_read_can_be_reopened() {
    let (mut state, w, rx, paths) = opened(&[("here.txt", b"plum\n"), ("stays.txt", b"fig\n")]);
    let disk = temp_path("unplugged");
    let far = disk.join("pear.txt");
    let tab = |path: &Path| session::TabSession { path: Some(path.to_path_buf()), ..Default::default() };
    let session = Session { tabs: vec![tab(&far)], ..Default::default() };
    state.restore_session(session, &w);
    until(&mut state, &w, &rx, "the refusal", |state| !state.win().closed.is_empty());
    assert_eq!(state.session().closed[0].path.as_ref(), Some(&far));

    // Asked for too early, behind one closed since: both can still be had.
    let index = state.win().tabs.iter().position(|tab| state.doc_of(tab.id).unwrap().path.as_ref() == Some(&paths[0])).unwrap();
    state.apply(Action::CloseTab(index), &w);
    assert_eq!(state.win().closed.len(), 2);
    let closed = |state: &AppState| state.win().closed.iter().map(|closed| closed.path.clone().unwrap()).collect::<Vec<_>>();
    assert_eq!(closed(&state), [far.clone(), paths[0].clone()]);
    state.win_mut().closed.rotate_left(1);
    state.apply(Action::ReopenClosedTab, &w);
    until(&mut state, &w, &rx, "the second refusal", |state| state.win().closed.len() == 2);
    assert_eq!(closed(&state), [far.clone(), paths[0].clone()]);

    std::fs::create_dir_all(&disk).unwrap();
    std::fs::write(&far, "pear\n").unwrap();
    state.win_mut().closed.rotate_left(1);
    state.apply(Action::ReopenClosedTab, &w);
    until(&mut state, &w, &rx, "the file", |state| state.doc_by_path(&far).is_some());
}

/// What was typed for a file is kept when its name is a folder's by now.
#[test]
fn text_kept_for_a_file_outlives_a_folder_taking_its_name() {
    let (w, rx) = Workers::new();
    let mut state = AppState::default();
    let path = temp_path("now-a-folder");
    std::fs::create_dir_all(&path).unwrap();
    let tab = session::TabSession { path: Some(path), text: Some(Rope::from_str("pear")), ..Default::default() };
    state.restore_session(Session { tabs: vec![tab], ..Default::default() }, &w);
    until(&mut state, &w, &rx, "the text", |state| state.docs.values().any(|doc| doc.path.is_none() && doc.text == "pear" && doc.is_dirty()));
}

/// Something that is let go of when the files it waits for are closed.
/// A file closed right after it moved or was made stays closed, whatever is
/// still to be said about its new name.
#[test]
fn a_file_closed_as_it_moves_stays_closed() {
    let (mut state, w, rx, paths) = opened(&[("stays.txt", b"fig\n"), ("moves.txt", b"plum\n")]);
    let moved = paths[1].with_file_name("moved.txt");
    crate::testing::rename(&paths[1], &moved).unwrap();
    state.apply(Action::PathMoved { from: paths[1].clone(), to: moved.clone() }, &w);
    state.apply(Action::CloseTab(1), &w);
    let made = moved.with_file_name("made.txt");
    state.apply(Action::Launched { launch: Box::new(crate::launch::Launch { named: vec![crate::launch::Named::of(made.clone())], ..Default::default() }), held: None }, &w);
    std::fs::write(&made, "pear\n").unwrap();
    state.apply(Action::CloseTab(1), &w);
    settle(&mut state, &w, &rx);
    assert_eq!(state.win().tabs.len(), 1);
    assert!(state.doc_by_path(&moved).is_none() && state.doc_by_path(&made).is_none());
}

fn waiter() -> (action::Waiter, std::sync::Weak<()>) {
    let stream = std::sync::Arc::new(());
    let is_held = std::sync::Arc::downgrade(&stream);
    (action::Waiter { _stream: Box::new(stream) }, is_held)
}

/// Whoever waits for a file goes on when it is closed here: whatever its name
/// is by then, in the last of its tabs, and at once if it never opened.
#[test]
fn a_launch_that_waits_goes_on_when_its_files_are_closed() {
    use crate::launch::{Launch, Named};
    let (mut state, w, rx, paths) = opened(&[("message.txt", b"plum\n"), ("stays.txt", b"fig\n")]);
    let ask = |path: &Path| Box::new(Launch { named: vec![Named::of(path.to_path_buf())], wait: true, ..Default::default() });
    let close = |state: &mut AppState, path: &Path| {
        let index = state.win().tabs.iter().position(|tab| state.doc_of(tab.id).unwrap().path.as_deref() == Some(path)).unwrap();
        state.apply(Action::CloseTab(index), &w);
    };
    // Open already.
    let (held, is_held) = waiter();
    state.apply(Action::Launched { launch: ask(&paths[0]), held: Some(held) }, &w);
    state.apply(Action::CloneTab(state.win().active_tab.unwrap()), &w);
    let renamed = paths[0].with_file_name("renamed.txt");
    crate::testing::rename(&paths[0], &renamed).unwrap();
    state.apply(Action::PathMoved { from: paths[0].clone(), to: renamed.clone() }, &w);
    close(&mut state, &renamed);
    assert!(is_held.strong_count() == 1, "it is still open in the other tab");
    close(&mut state, &renamed);
    assert_eq!(is_held.strong_count(), 0);

    // Read first, and one that is not there yet.
    let missing = renamed.with_file_name("made.txt");
    for path in [&renamed, &missing] {
        let (held, is_held) = waiter();
        state.apply(Action::Launched { launch: ask(path), held: Some(held) }, &w);
        assert_eq!(is_held.strong_count(), 1);
        until(&mut state, &w, &rx, "the file", |state| state.doc_by_path(path).is_some());
        assert_eq!(is_held.strong_count(), 1);
        close(&mut state, path);
        assert_eq!(is_held.strong_count(), 0, "{}", path.display());
    }

    // Gone between being asked for and being read.
    let launch = ask(&renamed);
    crate::workers::delete::file(&renamed).unwrap();
    let (held, is_held) = waiter();
    state.apply(Action::Launched { launch, held: Some(held) }, &w);
    until(&mut state, &w, &rx, "the refusal", |_| is_held.strong_count() == 0);
}

/// A launch is served on the virtual desktop it was made from, except for a
/// file or a folder that is open on another.
#[test]
fn a_launch_stays_on_its_desktop() {
    use crate::launch::{Launch, Named};
    use crate::user::session::{Desktop, Geometry};
    let (mut state, w, rx, paths) = opened(&[("plum.txt", b"plum\n"), ("fig.txt", b"fig\n"), ("pear.txt", b"pear\n")]);
    let launched = |state: &mut AppState, launch: Launch| {
        state.apply(Action::Launched { launch: Box::new(launch), held: None }, &w);
        state.should_raise.take().unwrap()
    };
    let of = |path: &Path| Launch { named: vec![Named::of(path.to_path_buf())], ..Default::default() };
    let text = || Launch { text: Some("piped".into()), ..Default::default() };
    let first = state.window;
    let new = paths[0].with_file_name("quince.txt");
    std::fs::write(&new, "quince\n").unwrap();

    // Where nobody says, it is all one desktop.
    assert_eq!(launched(&mut state, of(&new)), first);
    until(&mut state, &w, &rx, "the file", |state| state.doc_by_path(&new).is_some());

    state.apply(Action::WindowDesktop(first, Desktop(1)), &w);
    state.apply(Action::DesktopShown(Some(Desktop(0))), &w);
    let other = new.with_file_name("medlar.txt");
    std::fs::write(&other, "medlar\n").unwrap();
    let second = launched(&mut state, of(&other));
    assert_ne!(second, first, "a window of its own, here");
    state.apply(Action::WindowDesktop(second, Desktop(0)), &w);
    until(&mut state, &w, &rx, "the file", |state| state.doc_by_path(&other).is_some());
    state.apply(Action::FocusWindow(first), &w);
    assert_eq!(launched(&mut state, text()), second, "not the one used last");
    assert_eq!(launched(&mut state, of(&paths[0])), first, "it is open there");
    assert_eq!(state.windows().len(), 2);

    // The frame loop says where a window is, never on which desktop.
    state.apply(Action::WindowGeometry(first, Geometry { x: 9.0, ..Default::default() }), &w);
    let geometry = state.win_by(first).unwrap().geometry;
    assert_eq!((geometry.x, geometry.desktop), (9.0, Some(Desktop(1))));

    state.apply(Action::DesktopShown(Some(Desktop(5))), &w);
    state.apply(Action::WindowDesktop(first, Desktop::ALL), &w);
    assert_eq!(launched(&mut state, text()), first, "it is on every desktop");
    // One that was closed meanwhile.
    state.apply(Action::WindowDesktop(crate::state::window::WindowId(999), Desktop(0)), &w);
}

/// A file from outside goes to the window with it or with its folder, not to
/// the last one used, and a folder on show is not shown a second time.
#[test]
fn a_launch_goes_to_the_window_it_belongs_in() {
    use crate::launch::{Launch, Named};
    let root = temp_path("belongs");
    for folder in ["orchard/shed", "garden"] {
        std::fs::create_dir_all(root.join(folder)).unwrap();
    }
    let root = crate::disk::real(&root).unwrap();
    let file = root.join("orchard/shed/pear.txt");
    std::fs::write(&file, "one\ntwo\nthree\n").unwrap();
    let (w, rx) = Workers::new();
    let mut state = AppState::default();
    let launch = |paths: &[PathBuf]| Launch { named: paths.iter().cloned().map(Named::of).collect(), ..Default::default() };
    let launched = |state: &mut AppState, launch: Launch| {
        state.apply(Action::Launched { launch: Box::new(launch), held: None }, &w);
        let window = state.should_raise.take().unwrap();
        state.apply(Action::FocusWindow(window), &w);
        window
    };
    let orchard = launched(&mut state, launch(&[root.join("orchard")]));
    until(&mut state, &w, &rx, "the folder", |state| state.tree().is_root(&root.join("orchard")));
    let garden = launched(&mut state, launch(&[root.join("garden")]));
    until(&mut state, &w, &rx, "the folder", |state| state.tree().is_root(&root.join("garden")));
    assert_ne!(orchard, garden);
    assert_eq!(launched(&mut state, launch(&[root.join("orchard")])), orchard);
    assert_eq!(launched(&mut state, launch(&[root.join("garden")])), garden);
    assert_eq!(state.windows().len(), 3);

    let mut placed = launch(std::slice::from_ref(&file));
    placed.named[0].place = Some((2, 3));
    assert_eq!(launched(&mut state, placed.clone()), orchard);
    until(&mut state, &w, &rx, "the file", |state| state.doc_by_path(&file).is_some());
    let caret = |state: &AppState| state.views[&state.active_tab_id().unwrap()].cursor();
    assert_eq!(caret(&state), 6);
    placed.named[0].place = Some((3, 1));
    assert_eq!(launched(&mut state, placed), orchard);
    assert_eq!(caret(&state), 8, "open already, it goes to the place all the same");

    // Asked for by name, a window of its own, whatever is on show.
    let new = launched(&mut state, Launch { new_window: true, ..launch(std::slice::from_ref(&file)) });
    assert!(![orchard, garden].contains(&new));
    let new = launched(&mut state, Launch { new_window: true, ..launch(&[root.join("orchard")]) });
    until(&mut state, &w, &rx, "the folder", |state| state.win_by(new).unwrap().tree.roots() == [root.join("orchard")]);
    assert_eq!(state.windows().len(), 5);

    // One not made yet is shown there too, in a second view of the one buffer.
    let unmade = Launch { new_window: true, ..launch(&[root.join("garden/fig.txt")]) };
    let first = launched(&mut state, unmade.clone());
    let doc = state.views[&state.active_tab_id().unwrap()].doc;
    let second = launched(&mut state, unmade);
    assert_ne!(first, second);
    assert_eq!(state.win_by(second).unwrap().tabs.len(), 1);
    assert_eq!(state.views[&state.active_tab_id().unwrap()].doc, doc);
    assert_eq!(state.windows().len(), 7);

    // What came through a pipe is a buffer without a file, not saved.
    let was = state.docs.len();
    launched(&mut state, Launch { text: Some("piped".into()), ..Default::default() });
    assert_eq!((state.docs.len(), state.windows().len()), (was + 1, 7));
    let doc = state.doc_of(state.active_tab_id().unwrap()).unwrap();
    assert!(doc.path.is_none() && doc.is_dirty() && doc.text == "piped");
}

/// Whatever is done to a text, with however many carets, undoing all of it is
/// the text there was and redoing it is the text there is.
#[test]
fn anything_done_to_a_text_can_be_undone_and_done_again() {
    use tab::{Case, Transform, Transpose};
    let mut roll = crate::testing::dice(23);
    let (w, _rx) = Workers::new();
    let starts = [
        "",
        "fn main() {\n    let x = \"a b\";\n\n\tcall(x, 'y'); // é\n}\n",
        "uno dos\r\n  tres cuatro  \r\n\r\n<p class=\"a\">\u{1f468}\u{200d}\u{1f469} e\u{301}</p>\r\nlast",
        "a\rb\r\rc d",
        "mixed\r\nends\nhere\rand \u{2028}there\n\n\n",
    ];
    for round in 0..150 {
        let mut state = AppState::default();
        let was = starts[round % starts.len()];
        let doc = state.docs.insert(Document::new(None, Rope::from_str(was)));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        let mut done: Vec<String> = Vec::new();
        for _ in 0..25 {
            let len = state.docs[doc].len_chars();
            if roll(2) == 0 {
                let carets = (0..1 + roll(4))
                    .map(|_| Caret { anchor: roll(len + 1), ..Caret::at(roll(len + 1)) })
                    .collect();
                state.views.get_mut(&tab).unwrap().set_carets(carets);
            } else {
                let motions = [Motion::Left, Motion::Right, Motion::Up, Motion::Down, Motion::WordLeft, Motion::WordRight, Motion::LineStart, Motion::LineEnd];
                state.apply(Action::MoveCursor { tab, motion: motions[roll(motions.len())], extend: roll(2) == 0 }, &w);
            }
            let words = ["x", "(", "\"", "\n", "é\u{1f600}", "one\ntwo", "\r\n", " ", "}"];
            let word = words[roll(words.len())].to_string();
            let op = match roll(29) {
                0..=3 => EditOp::Insert(word),
                4 => EditOp::Paste(word),
                5 => EditOp::PasteIndented(word),
                6 | 7 => EditOp::Backspace,
                8 => EditOp::Delete,
                9 => EditOp::DeleteWord { forward: roll(2) == 0, part: roll(2) == 0 },
                10 => EditOp::DeleteToLine { end: roll(2) == 0 },
                11 => EditOp::Newline,
                12 => EditOp::Indent,
                13 => EditOp::Outdent,
                14 => EditOp::ToggleComment,
                15 => EditOp::ToggleBlockComment,
                16 => EditOp::DeleteSelection,
                17 => EditOp::Case([Case::Upper, Case::Lower, Case::Title, Case::Camel, Case::Snake, Case::Kebab][roll(6)]),
                18 => EditOp::Transform([Transform::UrlEncode, Transform::JsonEscape, Transform::HexDecode, Transform::HtmlEncode][roll(4)]),
                19 => EditOp::DuplicateLines,
                20 => EditOp::DeleteLines,
                21 => EditOp::MoveLines { down: roll(2) == 0 },
                22 => EditOp::ConvertIndent { tabs: roll(2) == 0 },
                23 => EditOp::SortLines,
                24 => EditOp::SwapQuotes,
                25 => EditOp::Transpose([Transpose::Chars, Transpose::Words, Transpose::Lines][roll(3)]),
                26 => EditOp::JoinLines,
                27 => EditOp::PasteCopied {
                    copied: tab::Copied { parts: (0..1 + roll(3)).map(|_| format!("{word}\n")).collect(), lines: roll(3) > 0 },
                    indented: roll(2) == 0,
                },
                _ => EditOp::WrapInTag("p".into()),
            };
            done.push(format!("{op:?} at {:?}", state.views[&tab].carets().iter().map(|c| c.range()).collect::<Vec<_>>()));
            state.apply(Action::Edit { tab, op }, &w);
            let len = state.docs[doc].len_chars();
            assert!(state.views[&tab].carets().iter().all(|c| c.range().1 <= len), "{done:#?}");
        }
        let is = state.docs[doc].text.to_string();
        while !state.docs[doc].history.steps().is_empty() {
            state.apply(Action::Undo { tab }, &w);
        }
        assert_eq!(state.docs[doc].text.to_string(), was, "{done:#?}");
        while !state.docs[doc].history.ahead().is_empty() {
            state.apply(Action::Redo { tab }, &w);
        }
        assert_eq!(state.docs[doc].text.to_string(), is, "{done:#?}");
    }
}

/// One file, one buffer, whatever name it is asked for by, and with the disk
/// asked on another thread.
#[cfg(unix)]
#[test]
fn a_file_asked_for_by_another_name_is_the_buffer_there_is() {
    let folder = temp_path("aliases");
    std::fs::create_dir_all(folder.join("real")).unwrap();
    std::os::unix::fs::symlink(folder.join("real"), folder.join("link")).unwrap();
    let folder = crate::disk::real(&folder).unwrap();
    let (real, link) = (folder.join("real/a.txt"), folder.join("link/a.txt"));
    std::fs::write(&real, "one\ntwo\nthree\n").unwrap();
    let (w, rx) = Workers::new();
    let mut state = AppState::default();
    let reveal = |path: &Path, line| Action::RevealLocation { path: path.into(), line, col: 1, utf16: false, from: None };
    let at = |state: &AppState| {
        let view = state.active_tab_id().unwrap();
        let doc = state.doc_of(view).unwrap();
        doc.line_of(state.views[&view].cursor())
    };

    // Both names at once, neither of them open yet.
    state.apply(Action::OpenPath(real.clone()), &w);
    state.apply(reveal(&link, 1), &w);
    until(&mut state, &w, &rx, "the file", |state| state.opening.is_empty());
    settle(&mut state, &w, &rx);
    assert_eq!((state.docs.len(), state.win().tabs.len()), (1, 1));
    assert_eq!(state.docs.values().next().unwrap().path.as_ref(), Some(&real));
    assert_eq!(at(&state), 1, "the jump asked for by the other name");

    // And the other name of one that is open, with text nobody saved.
    let tab = state.active_tab_id().unwrap();
    type_in(&mut state, &w, tab, "mine");
    let first = state.win().id;
    state.apply(Action::NewWindow, &w);
    let second = state.win().id;
    assert_ne!(first, second);
    state.apply(reveal(&link, 2), &w);
    until(&mut state, &w, &rx, "the view", |state| state.opening.is_empty());
    settle(&mut state, &w, &rx);
    assert_eq!(state.docs.len(), 1);
    assert_eq!(state.win_by(second).unwrap().tabs.len(), 1);
    assert_eq!(at(&state), 2);
    assert!(state.docs.values().next().unwrap().text.to_string().contains("mine"));

    // A folder by its other name is shown by its own.
    state.apply(Action::OpenPath(folder.join("link")), &w);
    until(&mut state, &w, &rx, "the folder", |state| state.opening.is_empty());
    assert_eq!(state.folders().first(), Some(&folder.join("real")));
}

/// A branch switched under an open folder is thousands of files at once: only
/// those open are read again, and the window is held no longer than a frame.
#[test]
fn thousands_of_files_changing_read_only_the_open_ones() {
    use crate::workers::lsp::Touch;
    let (mut state, w, rx, paths) = opened(&[("open-as-all-change.rs", b"old\n")]);
    std::fs::write(&paths[0], "new\n").unwrap();
    let folder = paths[0].parent().unwrap();
    let mut touched: Vec<_> = (0..20_000).map(|n| (folder.join(format!("src/deep/file-{n}.rs")), Touch::Changed)).collect();
    touched.push((paths[0].clone(), Touch::Changed));
    let before = Instant::now();
    state.apply(Action::FsChanged(touched), &w);
    println!("held {:?}", before.elapsed());
    let doc = state.doc_by_path(&paths[0]).unwrap();
    until(&mut state, &w, &rx, "the new text", |state| state.docs[doc].text == "new\n");
}

/// A file something else goes on writing keeps the reader's place, asks
/// nothing, and is one step back however often it was read again.
#[test]
fn a_file_written_over_and_over_keeps_the_place() {
    let line = |n: usize| format!("line {n}\n");
    let mut text: String = (0..500).map(line).collect();
    let (mut state, w, rx, paths) = opened(&[("written-over-and-over.log", text.as_bytes())]);
    let view = view_of(&state, &paths[0]);
    state.views.get_mut(&view).unwrap().set_cursor(4000, false);
    state.apply(Action::ScrollTo { tab: view, y: 300.0, x: 0.0, follow: false }, &w);
    for n in 500..520 {
        text.push_str(&line(n));
        // Never emptied first: one cut short for longer than `fs::REST` is taken at its word.
        let mut file = std::fs::OpenOptions::new().write(true).open(&paths[0]).unwrap();
        std::io::Write::write_all(&mut file, text.as_bytes()).unwrap();
        drop(file);
        state.apply(Action::FsChanged(vec![(paths[0].clone(), crate::workers::lsp::Touch::Changed)]), &w);
    }
    let doc = state.views[&view].doc;
    until(&mut state, &w, &rx, "the last of it", |state| state.docs[doc].text.len_lines() == 521);
    settle(&mut state, &w, &rx);
    assert!(!state.docs[doc].is_dirty() && state.win().dialog.is_none());
    assert_eq!((state.views[&view].cursor(), state.views[&view].scroll_y), (4000, 300.0));
}

/// Found while it is being written, a file is empty or cut short: it is read
/// once it is whole, and nobody is taken to the top of it.
#[test]
fn a_file_read_halfway_through_a_write_keeps_the_place() {
    use std::io::Write;
    let text: String = (0..500).map(|n| format!("line {n}\n")).collect();
    let touched = |path: &Path| Action::FsChanged(vec![(path.to_path_buf(), crate::workers::lsp::Touch::Changed)]);
    // A busy machine may hold the writing up until the file does stand still,
    // which is another case: then it is written anew.
    let written = (0..100).find_map(|_| {
        let (mut state, w, rx, paths) = opened(&[("halfway.log", text.as_bytes())]);
        let view = view_of(&state, &paths[0]);
        state.apply(Action::PlaceCursor { tab: view, pos: 4000, extend: false }, &w);
        let empty = Instant::now();
        let mut file = std::fs::File::create(&paths[0]).unwrap();
        state.apply(touched(&paths[0]), &w);
        std::thread::sleep(Duration::from_millis(5));
        file.write_all(format!("{text}more\n").as_bytes()).unwrap();
        (empty.elapsed() < crate::workers::fs::REST).then_some((state, w, rx, paths, view))
    });
    let (mut state, w, rx, paths, view) = written.expect("a file written without a pause");
    let doc = state.views[&view].doc;
    let touched = || touched(&paths[0]);
    state.apply(touched(), &w);
    until(&mut state, &w, &rx, "the rest of it", |state| state.docs[doc].text.len_lines() == 502);
    assert_eq!(state.views[&view].cursor(), 4000);
    // And one really cut short is what it says.
    std::fs::write(&paths[0], "").unwrap();
    state.apply(touched(), &w);
    until(&mut state, &w, &rx, "nothing", |state| state.docs[doc].text.len_chars() == 0);
}

/// Whatever is pressed, clicked, typed and folded in two views of one text, in
/// windows down to nothing: every frame draws, and every caret is in the text.
#[test]
fn any_input_leaves_two_views_of_a_text_that_can_be_drawn() {
    use egui::{Event, Key, Modifiers, PointerButton, Pos2, Vec2};
    let mut roll = crate::testing::dice(41);
    let (w, rx) = Workers::new();
    let starts = [
        String::new(),
        "fn main() {\n    if x {\n        call(\"a b\", 'y');\n    }\n\n\tlast(); // é\n}\n".repeat(6),
        format!("{}\r\n\t\t{}\n", "uno dos tres, ".repeat(60), "\u{1f468}\u{200d}\u{1f469} e\u{301} 梨と李".repeat(30)),
        "a\rb\r\rc \u{2028}d\n\n\n".to_string(),
    ];
    let keys = [
        Key::ArrowLeft, Key::ArrowRight, Key::ArrowUp, Key::ArrowDown, Key::Home, Key::End, Key::PageUp, Key::PageDown,
        Key::Enter, Key::Tab, Key::Backspace, Key::Delete, Key::Escape, Key::D, Key::L, Key::Z, Key::Y, Key::OpenBracket, Key::Slash,
    ];
    for round in 0..24 {
        let ctx = egui::Context::default();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(None, Rope::from_str(&starts[round % starts.len()])));
        state.open_doc_tab(doc);
        state.apply(Action::CloneTab(0), &w);
        let mut did: Vec<String> = Vec::new();
        for step in 0..60 {
            // A chord closes one, and Escape the row it opened.
            if state.win().tabs.is_empty() {
                break;
            }
            let tab = state.win().tabs[roll(state.win().tabs.len())].id;
            let len = state.docs[doc].len_chars();
            let held = [Modifiers::NONE, Modifiers::NONE, Modifiers::SHIFT, Modifiers::COMMAND | Modifiers::CTRL, Modifiers::ALT][roll(5)];
            let mut events = vec![Event::ModifiersChanged(held)];
            let at = Pos2::new(roll(700) as f32, roll(500) as f32);
            let which = roll(12);
            let action = match which {
                0 => Some(Action::ToggleWordWrap),
                1 => Some(Action::Fold { tab, at: (roll(2) == 0).then(|| roll(len + 1)), how: tab::FoldOp::Toggle }),
                2 => Some(Action::Scroll { tab, dx: roll(200) as f32 - 100.0, dy: roll(400) as f32 - 200.0 }),
                3 => Some(Action::AddCaret { tab, pos: grapheme_step(&state.docs[doc].text, roll(len + 1), false) }),
                4 => Some(Action::AddCaretVertical { tab, down: roll(2) == 0 }),
                5 => Some(Action::Undo { tab }),
                6 => {
                    let index = state.win().tabs.iter().position(|t| t.id == tab).unwrap();
                    Some(Action::SelectTab(index))
                }
                7 | 8 => {
                    let button = [PointerButton::Primary, PointerButton::Middle][roll(2)];
                    events.push(Event::PointerMoved(at));
                    for pressed in [true, false] {
                        events.push(Event::PointerButton { pos: at, button, pressed, modifiers: held });
                    }
                    None
                }
                9 => {
                    events.push(Event::Text(["x", "é", "\u{1f600}", "{", "\""][roll(5)].into()));
                    None
                }
                _ => {
                    let key = keys[roll(keys.len())];
                    for pressed in [true, false] {
                        events.push(Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers: held });
                    }
                    None
                }
            };
            did.push(format!("{which} {tab:?} {events:?}"));
            if let Some(action) = action {
                state.apply(action, &w);
            }
            let size = [Vec2::new(700.0, 500.0), Vec2::new(1.0, 1.0), Vec2::new(120.0, 60.0), Vec2::new(300.0, 900.0)][roll(9) % 4];
            state.sync_folds();
            state.sync_tree_rows();
            state.sync_tab_labels();
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, size)),
                time: Some(step as f64 / 30.0),
                events,
                ..Default::default()
            };
            let mut actions = Vec::new();
            let _ = crate::testing::frame(&ctx, raw, |ui| actions = crate::ui::render(&state, ui));
            for action in actions {
                state.apply(action, &w);
            }
            while let Ok(action) = rx.try_recv() {
                state.apply(action, &w);
            }
            if !state.docs.contains_key(doc) {
                break;
            }
            let text = &state.docs[doc].text;
            for view in state.views.values().filter(|view| view.doc == doc) {
                let carets = view.carets();
                assert!(view.scroll_y.is_finite() && view.scroll_x.is_finite() && view.scroll_y >= 0.0, "round {round}: {did:#?}");
                assert!(carets.windows(2).all(|two| two[0].range().1 <= two[1].range().0), "round {round}: {carets:?} {did:#?}");
                for pos in carets.iter().flat_map(|caret| [caret.anchor, caret.cursor]) {
                    assert!(pos <= text.len_chars(), "round {round}: {pos} of {} {did:#?}", text.len_chars());
                }
            }
        }
    }
}

/// What one caret takes away is not taken again for the next one, from
/// wherever that happens to be by then.
#[test]
fn carets_close_together_take_no_more_than_they_reach() {
    let (w, _rx) = Workers::new();
    let does = |text: &str, op: EditOp| {
        let mut state = AppState::default();
        // `|` is a caret, and `[` with `]` a selection.
        let (mut plain, mut carets, mut from) = (String::new(), Vec::new(), None);
        for c in text.chars() {
            let at = plain.chars().count();
            match c {
                '|' => carets.push(Caret::at(at)),
                '[' => from = Some(at),
                ']' => carets.push(Caret { anchor: from.take().unwrap(), ..Caret::at(at) }),
                c => plain.push(c),
            }
        }
        let doc = state.docs.insert(Document::new(None, Rope::from_str(&plain)));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        state.views.get_mut(&tab).unwrap().set_carets(carets);
        state.apply(Action::Edit { tab, op }, &w);
        let mut out: Vec<char> = state.docs[doc].text.chars().collect();
        for caret in state.views[&tab].carets().iter().rev() {
            match caret.has_selection() {
                true => {
                    out.insert(caret.range().1, ']');
                    out.insert(caret.range().0, '[');
                }
                false => out.insert(caret.cursor, '|'),
            }
        }
        let is: String = out.into_iter().collect();
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), plain);
        is
    };
    let word = |forward| EditOp::DeleteWord { forward, part: false };
    let line = |end| EditOp::DeleteToLine { end };
    for (text, op, is) in [
        ("top\n{one| two| three\nlast", line(true), "top\n{one|\nlast"),
        ("top\n{one| two| three|\nlast|", line(true), "top\n{one|\nlast|"),
        ("a|b [cd\nef] g", line(true), "a| g"),
        ("a pe|ar| ripe on", word(true), "a pe| on"),
        ("a p|e|a|r ripe| b on", word(true), "a p| ripe| on"),
        ("a pe|ar| ripe", word(false), "a | ripe"),
        ("one| two| x", line(false), "| x"),
        ("a(|)| b", EditOp::Backspace, "a| b"),
        ("a[bc]|d", EditOp::Backspace, "a|d"),
        ("a[bc]|d", EditOp::Delete, "a|d"),
        ("a|b|c|d", EditOp::Delete, "a|"),
        ("a|b|c|d", EditOp::Backspace, "|d"),
        ("p|ea|r x", EditOp::Transform(tab::Transform::Base64Encode), "c|GV|hcg== x"),
        ("one| two| x\ny", EditOp::WrapInTag("p".into()), "<[p]>one two x</[p]>\ny"),
    ] {
        assert_eq!(does(text, op.clone()), is, "{op:?} on {text:?}");
    }
}

/// Enter between breaks of another kind is a line, never half of the next one's.
#[test]
fn enter_makes_a_line_wherever_the_breaks_are_mixed() {
    let (w, _rx) = Workers::new();
    for (text, at) in [("a\rb\n", 3), ("a\rb\n\nc", 4), ("a\nb\rc", 4), ("a\r\nb\nc\rd", 4), ("a\rb\r", 3)] {
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(None, Rope::from_str(text)));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::PlaceCursor { tab, pos: at, extend: false }, &w);
        let lines = state.docs[doc].len_lines();
        state.apply(Action::Edit { tab, op: EditOp::Newline }, &w);
        assert_eq!(state.docs[doc].len_lines(), lines + 1, "{text:?} at {at}: {:?}", state.docs[doc].text.to_string());
        state.apply(Action::Edit { tab, op: EditOp::Backspace }, &w);
        assert_eq!(state.docs[doc].text.to_string(), text);
    }
}

/// Several carets deleting take exactly what each of them would by itself.
#[test]
fn carets_delete_what_each_of_them_would_alone() {
    let mut roll = crate::testing::dice(43);
    let (w, _rx) = Workers::new();
    let bits = ["a", "b", " ", " ", "_", ".", "\n", "\r\n", "é", "e\u{301}", "梨"];
    for _ in 0..1500 {
        let text: String = (0..roll(24)).map(|_| bits[roll(bits.len())]).collect();
        let rope = Rope::from_str(&text);
        let len = rope.len_chars();
        let mut at: Vec<usize> = (0..1 + roll(5)).map(|_| grapheme_step(&rope, roll(len + 1), false)).collect();
        at.sort_unstable();
        at.dedup();
        let op = match roll(6) {
            0 => EditOp::Delete,
            1 => EditOp::Backspace,
            2 | 3 => EditOp::DeleteWord { forward: roll(2) == 0, part: roll(2) == 0 },
            _ => EditOp::DeleteToLine { end: roll(2) == 0 },
        };
        let after = |carets: &[usize]| {
            let mut state = AppState::default();
            let doc = state.docs.insert(Document::new(None, rope.clone()));
            state.open_doc_tab(doc);
            let tab = state.active_tab_id().unwrap();
            state.views.get_mut(&tab).unwrap().set_carets(carets.iter().map(|at| Caret::at(*at)).collect());
            state.apply(Action::Edit { tab, op: op.clone() }, &w);
            let left: Vec<char> = state.docs[doc].text.chars().collect();
            (left, state.views[&tab].cursor())
        };
        let mut is_left = vec![true; len];
        for caret in &at {
            let (left, cursor) = after(&[*caret]);
            is_left[cursor..cursor + len - left.len()].fill(false);
        }
        let expected: String = rope.chars().zip(is_left).filter(|(_, is_left)| *is_left).map(|(c, _)| c).collect();
        assert_eq!(after(&at).0.into_iter().collect::<String>(), expected, "{op:?} at {at:?} of {text:?}");
    }
}

/// Another program renames a file as it is saved: the text is in the file, by
/// whatever name, and not only in a new one of the old name.
#[test]
fn a_save_that_a_rename_overtakes_is_in_the_file_that_was_renamed() {
    let (mut state, w, rx, paths) = opened(&[("overtaken.txt", b"was here\n"), ("beside.txt", b"")]);
    let to = temp_path("overtaken-moved.txt");
    let tab = view_of(&state, &paths[0]);
    type_in(&mut state, &w, tab, "typed ");
    crate::testing::rename(&paths[0], &to).unwrap();
    state.apply(Action::CloseTab(0), &w);
    let save = state.win().dialog.as_ref().unwrap().buttons.iter().position(|button| button.caption.starts_with("Save")).unwrap();
    state.apply(Action::AnswerDialog(save), &w);
    state.apply(Action::PathMoved { from: paths[0].clone(), to: to.clone() }, &w);
    settle(&mut state, &w, &rx);
    assert_eq!(std::fs::read_to_string(&to).unwrap(), "typed was here\n");
    assert!(state.doc_by_path(&to).is_none(), "and its tab went once it was written");
    assert!(until_gone(&paths[0]), "and no file is left of the old name");
}

/// The same when it is a folder above them that was renamed: the folders the
/// writes made again go with the files, but for one somebody has put a file in.
#[test]
fn saves_that_a_folders_rename_overtakes_leave_no_folder_of_the_old_name() {
    for is_used in [false, true] {
        let top = temp_path("overtaken-folders");
        let (from, to) = (top.join("old"), top.join("new"));
        std::fs::create_dir_all(from.join("deep")).unwrap();
        let names = ["deep/one.txt", "deep/two.txt"];
        let (mut state, w, rx, _) = opened(&[("above.txt", b"")]);
        for name in names {
            std::fs::write(from.join(name), "was here\n").unwrap();
            state.apply(Action::OpenPath(from.join(name)), &w);
            until(&mut state, &w, &rx, "the file", |state| state.doc_by_path(&from.join(name)).is_some());
            let tab = view_of(&state, &from.join(name));
            type_in(&mut state, &w, tab, "typed ");
        }
        crate::testing::rename(&from, &to).unwrap();
        for name in names {
            let doc = state.doc_by_path(&from.join(name)).unwrap();
            state.write_doc(doc, None, &w);
        }
        if is_used {
            until_there(&from.join(names[1]));
            std::fs::write(from.join("theirs.txt"), "").unwrap();
        }
        state.apply(Action::PathMoved { from: from.clone(), to: to.clone() }, &w);
        until(&mut state, &w, &rx, "the saves", |state| state.saving.is_empty());
        for name in names {
            assert_eq!(std::fs::read_to_string(to.join(name)).unwrap(), "typed was here\n");
        }
        assert!(until_gone(&from.join("deep")));
        match is_used {
            true => assert!(from.join("theirs.txt").exists()),
            false => assert!(until_gone(&from), "and the folder above it, made as well"),
        }
        assert!(top.is_dir(), "which was there before");
    }
}

fn until_there(path: &Path) {
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while !path.exists() {
        assert!(std::time::Instant::now() < end, "{} was never written", path.display());
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A file made by Save As is the user's, though the text went on to another
/// name before it was written.
#[test]
fn a_file_saved_as_twice_at_once_is_there_twice() {
    let (mut state, w, rx, paths) = opened(&[("twice.txt", b"was here\n")]);
    let tab = view_of(&state, &paths[0]);
    type_in(&mut state, &w, tab, "typed ");
    let doc = state.views[&tab].doc;
    let names = [temp_path("twice-one.txt"), temp_path("twice-two.txt")];
    for path in &names {
        state.apply(Action::SavedAs { doc, path: path.clone(), close: None }, &w);
    }
    until(&mut state, &w, &rx, "the saves", |state| state.saving.is_empty());
    // What was asked of the file worker before this is done when this is.
    let last = temp_path("twice-last.txt");
    w.fs.create(last.clone(), false);
    until(&mut state, &w, &rx, "the worker", |state| state.doc_by_path(&last).is_some());
    for path in &names {
        assert_eq!(std::fs::read_to_string(path).unwrap(), "typed was here\n");
    }
}

/// A file renamed by another program at the very moment it was replaced is gone
/// under its new name on Windows, and what was saved has the old one.
#[test]
fn a_rename_in_the_middle_of_a_save_loses_no_file() {
    let (mut state, w, rx, paths) = opened(&[("overtaken.txt", b"was here\n")]);
    let (from, to) = (paths[0].clone(), temp_path("overtaken-moved.txt"));
    let tab = view_of(&state, &from);
    type_in(&mut state, &w, tab, "typed ");
    state.apply(Action::SaveTab { index: state.win().active_tab.unwrap(), format: false }, &w);
    let saved = loop {
        match rx.recv_timeout(Duration::from_secs(20)).expect("the save") {
            saved @ Action::FileSaved { .. } => break saved,
            other => state.apply(other, &w),
        }
    };
    state.apply(Action::PathMoved { from: from.clone(), to: to.clone() }, &w);
    state.apply(saved, &w);
    until(&mut state, &w, &rx, "the save under its new name", |state| state.saving.is_empty());
    assert_eq!(std::fs::read_to_string(&to).unwrap(), "typed was here\n");
    assert!(until_gone(&from), "the old name is left behind");
    assert!(!state.docs[state.views[&tab].doc].is_dirty());
}

/// The file worker takes a file away on its own time.
fn until_gone(path: &Path) -> bool {
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while path.exists() && std::time::Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
    }
    !path.exists()
}

/// Tabs, windows and files opened, cloned, moved, renamed, saved and closed in
/// any order, with the safe answer to whatever is asked: each file is one
/// buffer, each tab has its view, and nothing typed is anywhere lost.
#[test]
fn no_order_of_windows_tabs_and_files_loses_what_was_typed() {
    let mut roll = crate::testing::dice(47);
    let mut fresh = 0;
    for round in 0..8 {
        let names: Vec<String> = (0..4).map(|n| format!("order-{round}-{n}.txt")).collect();
        let texts: Vec<(&str, &[u8])> = names[..2].iter().map(|name| (name.as_str(), b"was here\n".as_slice())).collect();
        let (mut state, w, rx, mut paths) = opened(&texts);
        let folder = paths[0].parent().unwrap().to_path_buf();
        for name in &names[2..] {
            std::fs::write(folder.join(name), "was here\n").unwrap();
            paths.push(folder.join(name));
        }
        let mut typed: Vec<String> = Vec::new();
        let mut did: Vec<String> = Vec::new();
        for _ in 0..60 {
            let window = state.windows()[roll(state.windows().len())].id;
            let tabs = state.win().tabs.len();
            let action = match roll(16) {
                0 | 1 => Action::OpenPath(paths[roll(paths.len())].clone()),
                2 => Action::NewFile,
                3 => Action::NewWindow,
                4 => Action::FocusWindow(window),
                5 if state.windows().len() > 1 => Action::CloseWindow(window),
                6 if tabs > 0 => Action::CloneTab(roll(tabs)),
                7 if tabs > 0 => Action::TabToNewWindow(roll(tabs)),
                8 if tabs > 0 => Action::CloseTab(roll(tabs)),
                9 if tabs > 0 => Action::SelectTab(roll(tabs)),
                10 if tabs > 1 => Action::MoveTab { from: roll(tabs), to: roll(tabs) },
                11 => {
                    // Another program, to a name nothing has had.
                    let at = roll(paths.len());
                    fresh += 1;
                    let to = folder.join(format!("order-moved-{fresh}.txt"));
                    crate::testing::rename(&paths[at], &to).unwrap();
                    Action::PathMoved { from: std::mem::replace(&mut paths[at], to.clone()), to }
                }
                12 => match state.active_doc().is_some_and(|doc| doc.path.is_some()) {
                    true => Action::SaveTab { index: state.win().active_tab.unwrap(), format: false },
                    false => Action::ReopenClosedTab,
                },
                13 => Action::CloseAllTabs,
                _ => match state.active_tab_id().filter(|tab| state.doc_of(*tab).is_some()) {
                    Some(tab) => {
                        let text = format!("<{round}.{}>", typed.len());
                        typed.push(text.clone());
                        Action::Edit { tab, op: EditOp::Insert(text) }
                    }
                    None => Action::NewFile,
                },
            };
            state.apply(action, &w);
            did.push(format!("{} windows, {} tabs, {} docs", state.windows().len(), state.win().tabs.len(), state.docs.len()));
            for n in 0..state.windows().len() {
                state.window = state.windows()[n].id;
                if let Some(dialog) = &state.win().dialog {
                    let safe = dialog.default;
                    state.apply(Action::AnswerDialog(safe), &w);
                }
            }
            if roll(3) > 0 {
                while let Ok(action) = rx.recv_timeout(Duration::from_millis(3)) {
                    state.apply(action, &w);
                }
            }
            if state.should_quit {
                break;
            }
            let mut seen = HashSet::new();
            for win in state.windows() {
                assert!(win.active_tab.map_or(win.tabs.is_empty(), |at| at < win.tabs.len()), "{did:#?}");
                for tab in &win.tabs {
                    assert!(seen.insert(tab.id), "a tab in two places: {did:#?}");
                    let view = state.views.get(&tab.id).unwrap_or_else(|| panic!("a tab without a view: {did:#?}"));
                    assert!(state.docs.contains_key(view.doc), "a view without a document: {did:#?}");
                }
            }
            let mut open = HashSet::new();
            for (id, doc) in &state.docs {
                assert!(doc.path.as_ref().is_none_or(|path| open.insert(path.clone())), "a file open twice: {did:#?}");
                assert!(state.views.values().any(|view| view.doc == id), "a document nobody shows: {did:#?}");
            }
        }
        settle(&mut state, &w, &rx);
        let on_disk: String = paths.iter().map(|path| std::fs::read_to_string(path).unwrap()).collect();
        for text in &typed {
            let is_open = state.docs.values().any(|doc| doc.text.to_string().contains(text.as_str()));
            assert!(is_open || on_disk.contains(text.as_str()), "round {round}: {text} is lost: {did:#?}");
        }
    }
}

/// No answer in a hand-edited file, however wild, stops a window being drawn.
#[test]
fn any_number_in_the_settings_and_the_theme_can_be_drawn_with() {
    let map = |value: serde_json::Value| value.as_object().unwrap().clone();
    let settings = map(serde_json::to_value(crate::user::settings::Settings::default()).unwrap());
    let metrics = map(serde_json::to_value(crate::user::theme::Metrics::default()).unwrap());
    let (w, _rx) = Workers::new();
    let mut state = AppState::default();
    let doc = state.docs.insert(Document::new(None, Rope::from_str(&"fn main() {\n\tlet x = (1, 2);\n}\n".repeat(40))));
    state.open_doc_tab(doc);
    let tab = state.active_tab_id().unwrap();
    state.views.get_mut(&tab).unwrap().set_carets(vec![Caret { anchor: 3, ..Caret::at(40) }, Caret::at(400)]);
    state.apply(Action::FindInFile { view: tab, pick: false }, &w);
    let ctx = egui::Context::default();
    let draw = |state: &mut AppState, what: &str| {
        for size in [egui::vec2(900.0, 600.0), egui::vec2(50.0, 30.0)] {
            state.sync_folds();
            state.sync_tree_rows();
            state.sync_tab_labels();
            let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)), ..Default::default() };
            let drawn = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut actions = Vec::new();
                let _ = crate::testing::frame(&ctx, raw, |ui| actions = crate::ui::render(state, ui));
                for action in actions {
                    state.apply(action, &w);
                }
            }));
            assert!(drawn.is_ok(), "{what} at {size:?}");
        }
    };
    let wild = [serde_json::json!(-1), serde_json::json!(0), serde_json::json!(1e9)];
    for value in wild {
        for name in settings.keys() {
            let mut answers = settings.clone();
            answers.insert(name.clone(), value.clone());
            state.apply_settings(crate::user::salvage::<crate::user::settings::Settings>(answers).clamped());
            draw(&mut state, &format!("{name}: {value}"));
        }
        state.apply_settings(Default::default());
        for name in metrics.keys() {
            let mut answers = metrics.clone();
            answers.insert(name.clone(), value.clone());
            *state.metrics_mut() = crate::user::salvage::<crate::user::theme::Metrics>(answers).clamped();
            draw(&mut state, &format!("{name}: {value}"));
        }
        *state.metrics_mut() = Default::default();
    }
}

/// Whatever somebody, a server or a program wrote, reading it answers.
#[test]
fn any_text_can_be_read_for_what_is_in_it() {
    use crate::syntax::{jsdoc, markdown, signature, Language};
    const PARTS: &[&str] = &[
        "#", "(", ")", "[", "]", "{", "}", "<", ">", "`", "```", "~~~", "*", "**", "_", "|", "|-|", ":", "::", "->", "=>", "\"", "'", "\\",
        "/", "//", "/**", "*/", "@param", "@", "é", "ß", "😀", "👩‍👩‍👧", "\u{301}", "\u{0}", "\u{2028}", " ", "  ", "\t", "\n", "\r\n", "\r", "-", "+", "1", "12.",
        "99999999999999999999", "a", "fn", "function", "def", "class", "const", "https://", "file://", "file:///", "%", "%2", "%C3%A9", "&amp;", "&#x", "&#1114112;", ";",
        "rgb(", "#fff", "@@ -1,2 +3 @@", "diff --git a/", "+++ b/", "<script>", "</script>", "<!--", "-->", "<br", "- [ ] ", "...", "?", ",", "\u{feff}", "C:\\", "~", "!",
    ];
    let mut roll = crate::testing::dice(71);
    for _ in 0..1500 {
        let mut some = || (0..roll(14)).map(|_| PARTS[roll(PARTS.len())]).collect::<String>();
        let (text, other) = (some(), some());
        let at = roll(text.chars().count() + 2);
        let read = std::panic::catch_unwind(|| {
            let _ = (jsdoc::above(&text), jsdoc::tags_above(&text), jsdoc::heads(&text), jsdoc::unmargined(&text));
            let _ = (signature::declared(&text), signature::split_note(&text));
            for language in [Language::Rust, Language::TypeScript, Language::Python] {
                let _ = signature::starts_over(&text, &other, language);
                let _ = signature::reading(&text, language, true);
                let lines = signature::broken(&text, 10, language, true);
                let _ = signature::followed(&text, (at.min(text.len()), text.len()), &lines);
                let _ = markdown::render(&text, language, Some(20));
            }
            let _ = (markdown::fence_tag(&text), markdown::as_written(&text), crate::syntax::color::parse(&text));
            let _ = (list::marker(&text), paths::is_url(&text), paths::file_uri(&text), paths::whole(&text), paths::span_at(&text, at));
            let _ = (paths::placed(&text), paths::unescape(&text), paths::of_uri(&text), paths::typed(&text));
            let _ = (needle::preserving(&text, &other), completion::score(&text, &other), completion::flatten(&text), palette::score(&text, &other), anything::split(&text));
            let _ = (crate::git::message_from(&text), crate::git::parse_branches(&text), crate::user::colors::parse(&text));
            let _ = (crate::user::jsonc::strip(&text), crate::user::jsonc::put(&text, "a", Some("1"), "what"), crate::user::jsonc::put_list(&text, std::slice::from_ref(&other)));
            let _ = (diff::patch(&text, &other, "a", "b"), diff::hunks(&text, &other));
            let rope = Rope::from_str(&text);
            let mut span = (at.min(rope.len_chars()), at.min(rope.len_chars()));
            while let Some(wider) = expand::grow(&rope, span.0, span.1, "./()", 4, &[], &|_| None) {
                assert!(wider.0 <= span.0 && wider.1 >= span.1 && wider != span && wider.1 <= rope.len_chars(), "{span:?} to {wider:?}");
                span = wider;
            }
            for (regex, whole) in [(false, false), (true, false), (false, true), (true, true)] {
                if let Ok(pattern) = needle::Pattern::new(&other, needle::Matching { regex, whole_word: whole, any_accent: at.is_multiple_of(2), lines: at.is_multiple_of(3), case: false }, "./()") {
                    let _ = pattern.spans_from(&text, 0);
                    let becomes = pattern.replacement(&text, true);
                    let _ = needle::Search::everywhere(pattern).replacements(&rope, None, &becomes);
                }
            }
            let mut after = text.clone();
            for splice in crate::workers::format::splices(&text, &other).iter().rev() {
                let chars: Vec<char> = after.chars().collect();
                after = chars[..splice.start].iter().chain(&splice.text.chars().collect::<Vec<_>>()).chain(&chars[splice.end..]).collect();
            }
            assert_eq!(after, other, "the edits a formatter made");
        });
        assert!(read.is_ok(), "{text:?} {other:?} {at}");
    }
}

/// Windows, tabs, text, carets, folds and scroll: a session of them, written
/// and read, is the session.
#[test]
fn any_session_comes_back_as_it_was_left() {
    let mut roll = crate::testing::dice(83);
    for round in 0..4 {
        let names: Vec<String> = (0..5).map(|n| format!("kept-{round}-{n}.rs")).collect();
        let body = "fn a() {\n    one();\n    if x {\n        two();\n    }\n}\n\nfn é😀() {\r\n\tb();\r\n}\n".repeat(3);
        let texts: Vec<(&str, &[u8])> = names.iter().map(|name| (name.as_str(), body.as_bytes())).collect();
        let (mut state, w, rx, paths) = opened(&texts);
        let mut did: Vec<String> = Vec::new();
        for _ in 0..50 {
            let window = state.windows()[roll(state.windows().len())].id;
            state.apply(Action::FocusWindow(window), &w);
            let tabs = state.win().tabs.len();
            let tab = state.active_tab_id();
            let what = roll(12);
            let action = match (what, tab) {
                (0, _) => Action::NewFile,
                (1, _) => Action::NewWindow,
                (2, _) if tabs > 1 => Action::TabToNewWindow(roll(tabs)),
                (3 | 4, _) if tabs > 0 => Action::SelectTab(roll(tabs)),
                (5, _) if tabs > 1 => Action::MoveTab { from: roll(tabs), to: roll(tabs) },
                (6, _) => Action::OpenPath(paths[roll(paths.len())].clone()),
                (7, Some(tab)) => Action::Edit { tab, op: EditOp::Insert(["x", "é", "\n", "\r\n", "{\n    y\n}\n", "😀"][roll(6)].into()) },
                (8, Some(tab)) => Action::Edit { tab, op: EditOp::DeleteLines },
                (9, Some(tab)) => {
                    let lines = state.doc_of(tab).map_or(1, |doc| doc.text.len_lines());
                    Action::Fold { tab, at: Some(roll(lines)), how: tab::FoldOp::Fold }
                }
                (10, Some(tab)) if tabs > 1 => {
                    let index = state.win().tabs.iter().position(|t| t.id == tab).unwrap();
                    match state.would_lose_work(tab) {
                        true => Action::SelectTab(0),
                        false => Action::CloseTab(index),
                    }
                }
                (_, Some(tab)) => {
                    let len = state.doc_of(tab).map_or(0, |doc| doc.len_chars());
                    let carets = (0..1 + roll(3)).map(|_| Caret { anchor: roll(len + 1), ..Caret::at(roll(len + 1)) }).collect();
                    state.views.get_mut(&tab).unwrap().set_carets(carets);
                    continue;
                }
                _ => continue,
            };
            did.push(what.to_string());
            state.apply(action, &w);
            while let Ok(action) = rx.recv_timeout(Duration::from_millis(3)) {
                state.apply(action, &w);
            }
        }
        settle(&mut state, &w, &rx);
        assert!(state.windows().iter().all(|win| win.dialog.is_none()), "{did:#?}");
        // What is no block any more is not folded again on the way back.
        for view in state.views.values_mut() {
            let doc = &state.docs[view.doc];
            let heads: Vec<usize> = view.folds.heads().into_iter().filter(|head| fold::extent(&doc.text, 4, *head).is_some()).collect();
            view.folds.set_heads(&doc.text, doc.version, 4, &heads);
        }
        let left = state.session();
        let written = serde_json::to_string(&left).unwrap();

        let (w, rx) = Workers::new();
        let mut back = AppState::default();
        back.restore_session(serde_json::from_str(&written).unwrap(), &w);
        until(&mut back, &w, &rx, "the tabs", |state| state.opening.is_empty());
        settle(&mut back, &w, &rx);
        let again = back.session();
        type Shown = (Option<usize>, Vec<(Option<PathBuf>, Option<String>, serde_json::Value)>);
        let shown = |active: Option<usize>, tabs: &[session::TabSession]| -> Shown {
            let tabs = tabs.iter().map(|tab| (tab.path.clone(), tab.text.as_ref().map(|text| text.to_string()), serde_json::to_value(&tab.view).unwrap()));
            (active, tabs.collect())
        };
        let windows = |session: &Session| -> Vec<Shown> {
            std::iter::once(shown(session.active, &session.tabs)).chain(session.windows.iter().map(|win| shown(win.active, &win.tabs))).collect()
        };
        let (again, left) = (windows(&again), windows(&left));
        assert_eq!(again.len(), left.len(), "round {round}: {did:?}");
        for (again, left) in again.iter().zip(&left) {
            assert_eq!((again.0, again.1.len()), (left.0, left.1.len()), "round {round}: {did:?}");
            for (again, left) in again.1.iter().zip(&left.1) {
                assert_eq!(again, left, "round {round}: {did:?}");
            }
        }
    }
}

/// Folders moved and copied with files open in them: a save lands where its
/// file is now, and nowhere it was.
#[test]
fn no_order_of_moves_and_saves_puts_a_file_in_two_places() {
    use std::collections::BTreeMap;
    fn on_disk(folder: &Path, found: &mut BTreeMap<PathBuf, String>) {
        // Any of it may be on its way somewhere else.
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            match entry.path() {
                path if path.is_dir() => on_disk(&path, found),
                path => drop(std::fs::read_to_string(&path).map(|text| found.insert(path, text))),
            }
        }
    }
    let mut roll = crate::testing::dice(101);
    for round in 0..6 {
        let root = temp_path("moves");
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::create_dir_all(root.join("c")).unwrap();
        let root = crate::disk::real(&root).unwrap();
        let mut said: BTreeMap<PathBuf, String> = BTreeMap::new();
        for name in ["a/1.txt", "a/b/2.txt", "a/b/3.txt", "c/4.txt", "5.txt"] {
            let path = root.join(name);
            std::fs::write(&path, format!("{name}\n")).unwrap();
            said.insert(path, format!("{name}\n"));
        }
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::ShowTreeRoot { path: root.clone(), window: None, reveal: None }, &w);
        // What is typed and not saved yet, by where its file is.
        let mut typed: BTreeMap<PathBuf, String> = BTreeMap::new();
        let mut did: Vec<String> = Vec::new();
        let mut next = 3;
        for step in 0..25 {
            let files: Vec<PathBuf> = said.keys().cloned().collect();
            let file = files[roll(files.len())].clone();
            // A file, or a folder above one that is not the root.
            let above: Vec<PathBuf> = file.ancestors().take_while(|path| **path != root).map(Path::to_path_buf).collect();
            let from = above[roll(above.len())].clone();
            let homes: Vec<PathBuf> = files.iter().filter_map(|path| Some(path.parent()?.to_path_buf())).filter(|home| !home.starts_with(&from)).collect();
            let home = if homes.is_empty() { root.clone() } else { homes[roll(homes.len())].clone() };
            let to = home.join(format!("n{step}"));
            let carried = |map: &BTreeMap<PathBuf, String>| -> BTreeMap<PathBuf, String> {
                let under = map.iter().filter_map(|(path, text)| Some((path.strip_prefix(&from).ok()?, text.clone())));
                under.map(|(rest, text)| (if rest.as_os_str().is_empty() { to.clone() } else { to.join(rest) }, text)).collect()
            };
            let what = next;
            did.push(format!("{what} {from:?} {to:?} {file:?}"));
            match what {
                0 | 1 => {
                    state.apply(Action::MovePath { from: from.clone(), to: to.clone() }, &w);
                    for map in [&mut said, &mut typed] {
                        let moved = carried(map);
                        map.retain(|path, _| !path.starts_with(&from));
                        map.extend(moved);
                    }
                }
                2 => {
                    state.apply(Action::CopyPathTo { from: from.clone(), to: to.clone() }, &w);
                    let copied = carried(&said);
                    said.extend(copied);
                }
                3 | 4 => {
                    state.apply(Action::OpenPath(file.clone()), &w);
                    until(&mut state, &w, &rx, "the file", |state| state.doc_by_path(&file).is_some() && state.opening.is_empty());
                    let view = view_of(&state, &file);
                    type_in(&mut state, &w, view, &format!("<{step}>"));
                    typed.insert(file.clone(), state.doc_of(view).unwrap().text.to_string());
                }
                _ => {
                    let views: Vec<TabId> = typed.keys().map(|path| view_of(&state, path)).collect();
                    for view in views {
                        state.write_now(view, &w);
                    }
                    said.append(&mut typed);
                }
            }
            // What moves or copies next does not wait for a save or a move to be done.
            next = roll(7);
            if what != 3 && what != 4 && next < 3 && step < 24 {
                continue;
            }
            let wait = |state: &AppState| {
                let mut found = BTreeMap::new();
                on_disk(&root, &mut found);
                found == said && state.saving.is_empty() && typed.keys().all(|path| state.doc_by_path(path).is_some())
            };
            let end = Instant::now() + Duration::from_secs(5);
            while !wait(&state) {
                let mut found = BTreeMap::new();
                if Instant::now() > end {
                    on_disk(&root, &mut found);
                    panic!("round {round}: {found:#?}\nand not {said:#?}: {did:#?}");
                }
                if let Ok(action) = rx.recv_timeout(Duration::from_millis(5)) {
                    state.apply(action, &w);
                }
            }
            for (path, text) in &typed {
                assert_eq!(state.docs[state.doc_by_path(path).unwrap()].text.to_string(), *text, "round {round}: {did:#?}");
            }
        }
    }
}

/// Take away, or give back, the right to write a file: for a system that
/// replaces it, its folder's too.
fn deny(path: &Path, is_denied: bool) {
    for held in [path, path.parent().unwrap()] {
        let mut rights = held.metadata().unwrap().permissions();
        #[cfg(unix)]
        std::os::unix::fs::PermissionsExt::set_mode(&mut rights, if is_denied { 0o555 } else { 0o755 });
        #[cfg(not(unix))]
        rights.set_readonly(is_denied);
        std::fs::set_permissions(held, rights).unwrap();
    }
}

/// What only an administrator may write is offered to one: the text stays
/// unsaved until it is written, and a tab closing over it waits.
#[test]
fn a_save_that_is_denied_offers_to_ask_an_administrator() {
    for said in [None, Some("Save as Administrator"), Some("Cancel")] {
        let (mut state, mut w, rx, root) = project("", &[("denied.txt", b"was here\n")]);
        let path = root.join("denied.txt");
        // Nobody is asked for a password here: `make administrator` does that.
        w.administrator = |actions, save, path, text, _| {
            deny(&path, false);
            std::fs::write(&path, text.to_string()).unwrap();
            actions.send(Action::FileSaved { save, path, disk: None, made: None }).unwrap();
        };
        let tab = open_in(&mut state, &w, &rx, &path);
        type_in(&mut state, &w, tab, "typed ");
        deny(&path, true);
        state.apply(Action::SaveAndCloseView(tab), &w);
        // Whether there is an administrator to ask is this machine's to say.
        let failed = loop {
            match rx.recv_timeout(Duration::from_secs(20)).expect("the save is refused") {
                Action::SaveFailed { save, path, error, .. } => break Action::SaveFailed { save, path, error, is_denied: said.is_some() },
                Action::FileSaved { .. } => panic!("it was written"),
                other => state.apply(other, &w),
            }
        };
        state.apply(failed, &w);
        assert!(state.saving.is_empty() && state.views.contains_key(&tab));
        let Some(said) = said else {
            assert!(state.win().dialog.is_none(), "nobody else could write it either");
            deny(&path, false);
            continue;
        };
        let dialog = state.win().dialog.as_ref().unwrap();
        assert_eq!(dialog.buttons[dialog.default].caption, "Cancel");
        assert_eq!(dialog.paths, [path.display().to_string()]);
        let button = dialog.buttons.iter().position(|button| button.caption == said).unwrap();
        state.apply(Action::AnswerDialog(button), &w);
        let is_asked = said != "Cancel";
        assert_eq!(state.saving.len(), usize::from(is_asked));
        assert!(state.docs[state.views[&tab].doc].edited());
        if is_asked {
            until(&mut state, &w, &rx, "the save", |state| !state.views.contains_key(&tab));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "typed was here\n");
        } else {
            deny(&path, false);
        }
    }
}

/// A project to open files of, with this in its `.editorconfig`.
fn project(config: &str, files: &[(&str, &[u8])]) -> (AppState, Workers, Replies, PathBuf) {
    let root = temp_path("project");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join(".editorconfig"), format!("root = true\n[*]\n{config}\n")).unwrap();
    for (name, bytes) in files {
        std::fs::write(root.join(name), bytes).unwrap();
    }
    let (w, rx) = Workers::new();
    (AppState::default(), w, rx, crate::disk::real(&root).unwrap())
}

fn open_in(state: &mut AppState, w: &Workers, rx: &Replies, path: &Path) -> TabId {
    state.apply(Action::OpenPath(path.to_path_buf()), w);
    until(state, w, rx, "the file", |state| state.doc_by_path(path).is_some());
    settle(state, w, rx);
    view_of(state, path)
}

fn saved(state: &mut AppState, w: &Workers, rx: &Replies, path: &Path) -> Vec<u8> {
    save(state, w);
    until(state, w, rx, "the save", |state| state.saving.is_empty());
    std::fs::read(path).unwrap()
}

#[test]
fn a_project_says_how_its_files_are_indented_and_saved() {
    let config = "indent_style = tab\ntab_width = 3\nend_of_line = crlf\ntrim_trailing_whitespace = false\ninsert_final_newline = false";
    let (mut state, w, rx, root) = project(config, &[("a.txt", b"if\n  a  \n  b")]);
    let path = root.join("a.txt");
    let tab = open_in(&mut state, &w, &rx, &path);
    let doc = state.doc_of(tab).unwrap();
    assert!(state.indent_tabs(doc), "over the spaces it has");
    assert_eq!(state.tab_width(doc), 3);
    type_in(&mut state, &w, tab, "x");
    assert_eq!(saved(&mut state, &w, &rx, &path), b"xif\r\n  a  \r\n  b");
    // By hand comes first, and is kept.
    state.apply(Action::SetIndentTabs { view: tab, tabs: false }, &w);
    state.apply(Action::SetTabWidth { view: Some(tab), width: 5 }, &w);
    state.apply(Action::SetLineEnding { view: tab, ending: document::LineEnding::Lf }, &w);
    let doc = state.doc_of(tab).unwrap();
    assert_eq!((state.indent_tabs(doc), state.tab_width(doc)), (false, 5));
    assert_ne!(state.settings().tab_width, 5, "this file's, not everybody's");
    assert_eq!(saved(&mut state, &w, &rx, &path), b"xif\n  a  \n  b");
    // Not followed, it says nothing.
    state.settings_mut().editorconfig = false;
    type_in(&mut state, &w, tab, "y");
    assert_eq!(saved(&mut state, &w, &rx, &path), b"xyif\n  a  \n  b\n", "ends as the settings say");
    crate::workers::delete::dir_all(&root).unwrap();
}

/// What was changed in it is so for what is open, and what was taken away is not.
#[test]
fn a_change_of_the_project_reaches_the_files_that_are_open() {
    let (mut state, w, rx, root) = project("indent_style = tab", &[("a.txt", b"")]);
    let (path, config) = (root.join("a.txt"), root.join(".editorconfig"));
    let tab = open_in(&mut state, &w, &rx, &path);
    assert!(state.indent_tabs(state.doc_of(tab).unwrap()));
    std::fs::write(&config, "root = true\n[*.txt]\nindent_style = space\nindent_size = 7\n").unwrap();
    until(&mut state, &w, &rx, "the new answer", |state| state.tab_width(state.doc_of(tab).unwrap()) == 7);
    assert!(!state.indent_tabs(state.doc_of(tab).unwrap()));
    // Renamed out of what it is about.
    let away = root.join("a.md");
    std::fs::rename(&path, &away).unwrap();
    state.apply(Action::PathMoved { from: path, to: away }, &w);
    until(&mut state, &w, &rx, "the new name's", |state| state.tab_width(state.doc_of(tab).unwrap()) != 7);
    crate::workers::delete::dir_all(&root).unwrap();
}

/// A new file is written as the project says; one that is there keeps what it
/// is in, unless its bytes could be anything.
#[test]
fn a_project_says_what_its_new_files_are_written_in() {
    let latin = "café";
    for (charset, was, reads, becomes) in [
        ("utf-8-bom", &b""[..], "", &b"\xef\xbb\xbfx\n"[..]),
        ("utf-8-bom", b"\xc3\xa9\n", "é\n", b"x\xc3\xa9\n"),
        ("utf-16le", b"", "", b"\xff\xfex\0\n\0"),
        ("latin1", b"", "", b"x\n"),
        ("latin1", b"caf\xe9\n", "café\n", b"xcaf\xe9\n"),
        ("latin1", "café\n".as_bytes(), "café\n", "xcafé\n".as_bytes()),
        ("cp437", b"\xc9\xcd\x82\n", "\u{2554}\u{2550}é\n", b"x\xc9\xcd\x82\n"),
        ("nonsense", b"", "", b"x\n"),
    ] {
        let (mut state, w, rx, root) = project(&format!("charset = {charset}"), &[("a.txt", was)]);
        let path = root.join("a.txt");
        let tab = open_in(&mut state, &w, &rx, &path);
        assert_eq!(state.doc_of(tab).unwrap().text.to_string(), reads, "{charset}");
        assert!(!state.doc_of(tab).unwrap().is_dirty(), "{charset}: opening is no edit");
        type_in(&mut state, &w, tab, "x");
        assert_eq!(saved(&mut state, &w, &rx, &path), becomes, "{charset} over {was:?}");
        assert!(!state.doc_of(tab).unwrap().is_dirty());
        crate::workers::delete::dir_all(&root).unwrap();
    }
    // ASCII is Latin-1 as well, and goes on as it.
    let (mut state, w, rx, root) = project("charset = latin1", &[("a.txt", b"cafe\n")]);
    let path = root.join("a.txt");
    let tab = open_in(&mut state, &w, &rx, &path);
    type_in(&mut state, &w, tab, latin);
    assert_eq!(saved(&mut state, &w, &rx, &path), b"caf\xe9cafe\n");
    crate::workers::delete::dir_all(&root).unwrap();
}

/// A buffer saved for the first time follows the project it is saved into.
#[test]
fn a_new_buffer_is_saved_as_its_project_says() {
    let (mut state, w, rx, root) = project("end_of_line = crlf\ncharset = utf-8-bom\ninsert_final_newline = false", &[]);
    let path = root.join("new.txt");
    state.apply(Action::NewFile, &w);
    let tab = state.active_tab_id().unwrap();
    type_in(&mut state, &w, tab, "a\nb");
    let doc = state.views[&tab].doc;
    let config = crate::user::editor_config::EditorConfig::of(&path);
    state.apply(Action::ConfigRead { path: path.clone(), config }, &w);
    state.apply(Action::SavedAs { doc, path: path.clone(), close: None }, &w);
    until(&mut state, &w, &rx, "the save", |state| state.saving.is_empty());
    assert_eq!(std::fs::read(&path).unwrap(), b"\xef\xbb\xbfa\r\nb");
    assert!(state.configs_wanted.is_empty());
    crate::workers::delete::dir_all(&root).unwrap();
}

/// The mark is put in and taken out by the encoding it is saved with, never
/// twice, and an undo has it back.
#[test]
fn a_byte_order_mark_comes_and_goes_with_the_encoding() {
    let (mut state, w, rx, paths) = opened(&[("marked", "é\n".as_bytes())]);
    let tab = view_of(&state, &paths[0]);
    let save_in = |state: &mut AppState, name: &str| {
        let encoding = encoding::named(name).unwrap();
        state.apply(Action::SetEncoding { view: tab, encoding, reopen: false, confirmed: false }, &w);
        until(state, &w, &rx, "the save", |state| state.saving.is_empty());
        assert_eq!(state.doc_of(tab).unwrap().written_in(), encoding, "{name}");
        std::fs::read(&paths[0]).unwrap()
    };
    for _ in 0..2 {
        assert_eq!(save_in(&mut state, "UTF-8 with BOM"), b"\xef\xbb\xbf\xc3\xa9\n");
    }
    assert_eq!(save_in(&mut state, "UTF-16LE"), b"\xff\xfe\xe9\0\n\0");
    assert_eq!(save_in(&mut state, "UTF-16BE without BOM"), b"\0\xe9\0\n");
    assert_eq!(save_in(&mut state, "UTF-8 with BOM"), b"\xef\xbb\xbf\xc3\xa9\n");
    assert_eq!(save_in(&mut state, "CP850"), b"\x82\n");
    assert_eq!(save_in(&mut state, "UTF-8"), b"\xc3\xa9\n");
    state.apply(Action::Undo { tab }, &w);
    assert!(state.doc_of(tab).unwrap().is_marked());
}

/// A file in UTF-16 with no mark is read, saved without one, and comes back
/// in a session the same.
#[test]
fn utf16_with_no_mark_stays_without_it() {
    let (mut state, w, rx, paths) = opened(&[("wide", b"h\0i\0\n\0")]);
    let tab = view_of(&state, &paths[0]);
    assert_eq!(state.doc_of(tab).unwrap().text.to_string(), "hi\n");
    let name = state.doc_of(tab).unwrap().written_in().name();
    assert_eq!(encoding::named(name), state.doc_of(tab).unwrap().encoding);
    type_in(&mut state, &w, tab, "o");
    assert_eq!(saved(&mut state, &w, &rx, &paths[0]), b"o\0h\0i\0\n\0");
    // Read again as the marked one, the file says it is not.
    let encoding = encoding::named("UTF-16LE").unwrap();
    state.apply(Action::SetEncoding { view: tab, encoding, reopen: true, confirmed: true }, &w);
    until(&mut state, &w, &rx, "the file's say", |state| state.doc_of(tab).unwrap().written_in().name() == name);
}

/// Whatever a disk takes for a name: as long as there may be, and with what a
/// shell, an address, Finder or a line of a list would read as something else.
#[cfg(unix)]
#[test]
fn a_file_of_any_name_is_opened_saved_copied_and_moved() {
    let root = temp_path("named");
    std::fs::create_dir_all(root.join("into")).unwrap();
    let root = crate::disk::real(&root).unwrap();
    let names = [
        "x".repeat(255),
        "\u{e9}".repeat(120),
        "two\nlines".into(),
        "a:b".into(),
        "100% #1?&c".into(),
        "-rf".into(),
        "back\\slash \"quoted\" '$HOME'".into(),
        " around ".into(),
        "ends in a dot.".into(),
        "\u{1f469}\u{200d}\u{1f4bb} \u{5e9}\u{5dc}\u{5d5}\u{5dd}".into(),
    ];
    let (w, rx) = Workers::new();
    let mut state = AppState::default();
    state.apply(Action::ShowTreeRoot { path: root.clone(), window: None, reveal: None }, &w);
    for name in &names {
        let (path, moved) = (root.join(name), root.join("into").join(name));
        std::fs::write(&path, "was here\n").unwrap();
        let tab = open_in(&mut state, &w, &rx, &path);
        type_in(&mut state, &w, tab, "typed ");
        assert_eq!(saved(&mut state, &w, &rx, &path), b"typed was here\n", "{name:?}");
        let copied = crate::workers::os::uri_to_path(&crate::state::paths::file_url(&path));
        assert_eq!(copied.as_ref(), Some(&path), "as it goes to the clipboard and back");
        w.fs.copy(path.clone(), moved.clone());
        until(&mut state, &w, &rx, "the copy", |state| state.win().status.starts_with("copied"));
        assert_eq!(std::fs::read(&moved).unwrap(), b"typed was here\n", "{name:?}");
        crate::workers::delete::file(&moved).unwrap();
        w.fs.rename(path.clone(), moved.clone());
        until(&mut state, &w, &rx, "the move", |state| state.doc_by_path(&moved).is_some());
        type_in(&mut state, &w, tab, "again ");
        assert_eq!(saved(&mut state, &w, &rx, &moved), b"typed again was here\n", "{name:?}");
        assert!(!path.exists());
        state.apply(Action::CloseView(tab), &w);
        state.set_status("");
    }
    let mut left: Vec<String> = std::fs::read_dir(root.join("into")).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    left.sort();
    let mut names = names.to_vec();
    names.sort();
    assert_eq!(left, names);
}

/// Text the session kept is not written over a file that changed while the
/// editor was not running, unless somebody says so.
#[test]
fn a_file_changed_while_the_editor_was_away_is_asked_about() {
    for changed in [true, false] {
        let (mut state, w, rx, paths) = opened(&[("away.txt", b"pear\n")]);
        let tab = view_of(&state, &paths[0]);
        type_in(&mut state, &w, tab, "my ");
        let written = serde_json::to_string(&state.session()).unwrap();
        drop((state, w, rx));
        if changed {
            std::fs::write(&paths[0], "plum\n").unwrap();
        }

        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        state.restore_session(serde_json::from_str(&written).unwrap(), &w);
        until(&mut state, &w, &rx, "the tab", |state| state.doc_by_path(&paths[0]).is_some());
        settle(&mut state, &w, &rx);
        state.ask_about_disk(&w);
        let asks = state.win().dialog.as_ref().is_some_and(|dialog| dialog.about_a_change_on_disk(&paths[0]));
        assert_eq!(asks, changed);
        let tab = view_of(&state, &paths[0]);
        assert!(state.doc_of(tab).unwrap().is_dirty());
        assert_eq!(state.doc_of(tab).unwrap().text.to_string(), "my pear\n");
    }
}

/// Text typed in a file is kept when another buffer is saved over that file.
#[test]
fn saving_as_an_open_file_keeps_what_was_unsaved_in_it() {
    for has_file in [true, false] {
        let (mut state, w, rx, paths) = opened(&[("target.txt", b"fig\n"), ("source.txt", b"plum\n")]);
        let target = view_of(&state, &paths[0]);
        type_in(&mut state, &w, target, "unsaved ");
        if !has_file {
            state.apply(Action::NewFile, &w);
            let tab = state.active_tab_id().unwrap();
            type_in(&mut state, &w, tab, "plum\n");
        }
        let doc = match has_file {
            true => state.doc_by_path(&paths[1]).unwrap(),
            false => state.views[&state.active_tab_id().unwrap()].doc,
        };
        state.apply(Action::SavedAs { doc, path: paths[0].clone(), close: None }, &w);
        until(&mut state, &w, &rx, "the save", |state| state.saving.is_empty());
        settle(&mut state, &w, &rx);
        assert_eq!(std::fs::read_to_string(&paths[0]).unwrap(), "plum\n");
        let kept = state.doc_of(target).unwrap();
        assert_eq!((kept.text.to_string().as_str(), &kept.path), ("unsaved fig\n", &None));
        assert!(kept.is_dirty());
    }
}

/// A pipe is no file to read: waiting for one would stop the saves beside it.
#[cfg(unix)]
#[test]
fn a_pipe_is_not_opened() {
    let (mut state, w, rx, paths) = opened(&[("beside.txt", b"fig\n")]);
    let pipe = temp_path("a-pipe");
    assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    state.apply(Action::OpenPath(pipe.clone()), &w);
    settle(&mut state, &w, &rx);
    let tab = view_of(&state, &paths[0]);
    type_in(&mut state, &w, tab, "a ");
    save(&mut state, &w);
    until(&mut state, &w, &rx, "the save", |state| state.saving.is_empty());
    assert_eq!(std::fs::read_to_string(&paths[0]).unwrap(), "a fig\n");
    assert!(state.opening.is_empty() && state.doc_by_path(&pipe).is_none());
}

/// A name that is no text is one more name, and does not keep the rest of the
/// session from being written.
#[cfg(target_os = "linux")]
#[test]
fn a_name_that_is_not_utf8_is_in_the_session() {
    use std::os::unix::ffi::OsStringExt;
    let root = temp_path("odd");
    let folder = root.join(std::ffi::OsString::from_vec(b"a\xf1o".to_vec()));
    std::fs::create_dir_all(&folder).unwrap();
    let folder = crate::disk::real(&folder).unwrap();
    let path = folder.join(std::ffi::OsString::from_vec(b"pi\xf1a.txt".to_vec()));
    std::fs::write(&path, "pear\n").unwrap();
    let (mut state, w, rx, _) = opened(&[]);
    state.apply(Action::ShowTreeRoot { path: folder.clone(), window: None, reveal: None }, &w);
    state.apply(Action::OpenPath(path.clone()), &w);
    until(&mut state, &w, &rx, "the file", |state| state.doc_by_path(&path).is_some());
    let tab = view_of(&state, &path);
    type_in(&mut state, &w, tab, "my ");
    let written = serde_json::to_string(&state.session()).unwrap();
    let back: Session = serde_json::from_str(&written).unwrap();
    assert_eq!(back.tree_roots, [folder]);
    assert_eq!(back.tabs[0].path.as_ref(), Some(&path));
    assert!(back.tabs[0].text.as_ref().is_some_and(|text| text == "my pear\n"));
}

/// What is unsaved is on the disk before the editor goes, or it is asked about.
#[test]
fn quitting_waits_for_what_is_unsaved_to_be_written() {
    let (mut state, w, _rx, _) = opened(&[]);
    state.apply(Action::Quit, &w);
    assert!(std::mem::take(&mut state.should_quit), "nothing to keep");
    state.apply(Action::NewFile, &w);
    let tab = state.active_tab_id().unwrap();
    type_in(&mut state, &w, tab, "work");
    // One of an earlier text is under way.
    let long_ago = Instant::now().checked_sub(Duration::from_secs(30)).unwrap();
    assert!(state.journal_due().is_err());
    state.journal.moved = Some((long_ago, long_ago));
    assert!(state.journal_due().is_ok());
    state.apply(Action::Quit, &w);
    assert!(!state.should_quit && state.journal_due().is_err());
    state.apply(Action::Journaled(Ok(())), &w);
    assert!(!state.should_quit, "that was not all of it");
    assert!(state.journal_due().is_ok());
    state.apply(Action::Journaled(Err("no space left".into())), &w);
    let dialog = state.win().dialog.as_ref().unwrap();
    assert!(!state.should_quit && dialog.message.contains("no space left"));
    let safe = dialog.default;
    state.apply(Action::AnswerDialog(safe), &w);
    assert!(!state.should_quit);

    state.apply(Action::Quit, &w);
    assert!(state.journal_due().is_ok());
    state.apply(Action::Journaled(Ok(())), &w);
    assert!(state.should_quit);
}

/// A picture opens in a tab, comes back with the session, follows its file, and
/// nothing that saves ever writes over it.
#[test]
fn a_picture_is_shown_and_never_written() {
    let root = temp_path("a-picture");
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("a.png");
    let make = |width: u32| image::DynamicImage::new_rgba8(width, 4).save(&path).unwrap();
    make(6);
    let bytes = std::fs::read(&path).unwrap();
    let (w, rx) = Workers::new();
    let mut state = AppState::default();
    state.apply(Action::OpenPath(path.clone()), &w);
    let width = |state: &AppState| state.doc_by_path(&path).and_then(|id| state.docs[id].picture.as_ref()).map(|picture| picture.width);
    until(&mut state, &w, &rx, "the picture", |state| width(state) == Some(6));
    let tab = view_of(&state, &path);
    let ctx = egui::Context::default();
    let raw = || egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 600.0))), ..Default::default() };
    for _ in 0..2 {
        let _ = crate::testing::frame(&ctx, raw(), |ui| {
            crate::ui::render(&state, ui);
        });
    }

    type_in(&mut state, &w, tab, "x");
    let index = state.win().active_tab.unwrap();
    for action in [Action::SaveTab { index, format: true }, Action::SaveTab { index, format: false }, Action::SaveAs(index), Action::SaveAllTabs] {
        state.apply(action, &w);
    }
    let doc = state.doc_by_path(&path).unwrap();
    state.write_doc(doc, Some(tab), &w);
    assert!(state.saving.is_empty() && state.asks.is_empty());
    assert!(state.docs[doc].text.len_chars() == 0 && !state.docs[doc].is_dirty());
    assert_eq!(std::fs::read(&path).unwrap(), bytes);

    // Made again by something else, or half of it.
    make(9);
    let changed = || Action::FsChanged(vec![(path.clone(), crate::workers::lsp::Touch::Changed)]);
    state.apply(changed(), &w);
    until(&mut state, &w, &rx, "the new one", |state| width(state) == Some(9));
    let whole = std::fs::read(&path).unwrap();
    std::fs::write(&path, &whole[..20]).unwrap();
    state.apply(changed(), &w);
    std::fs::write(&path, &whole).unwrap();
    state.apply(Action::ReloadTab(index), &w);
    until(&mut state, &w, &rx, "it to settle", |state| width(state) == Some(9));
    assert_eq!(state.win().tabs.len(), 1);

    let session = state.session();
    assert_eq!(session.tabs.len(), 1);
    let (w, rx) = Workers::new();
    let mut again = AppState::default();
    again.apply(Action::RestoreSession(Box::new(session)), &w);
    until(&mut again, &w, &rx, "the picture again", |state| width(state) == Some(9));

    // What only has the name of one opens as the text it is.
    let text = root.join("notes.png");
    std::fs::write(&text, "only words\n").unwrap();
    again.apply(Action::OpenPath(text.clone()), &w);
    until(&mut again, &w, &rx, "the text", |state| state.doc_by_path(&text).is_some_and(|id| state.docs[id].text == "only words\n"));
    let _ = crate::workers::delete::dir_all(&root);
}
