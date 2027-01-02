use super::*;
use crate::testing::rename;
use crate::workers::delete;
use std::fs::{create_dir_all, write};

/// A folder of its own, and a checker told what of it is wanted.
struct On {
    root: PathBuf,
    checker: Checker,
}

impl On {
    fn new(name: &str, folders: &[&str], files: &[&str]) -> On {
        let root = crate::testing::temp_path(name);
        for dir in folders {
            create_dir_all(root.join(dir)).unwrap();
        }
        for file in files {
            create_dir_all(root.join(file).parent().unwrap()).unwrap();
            write(root.join(file), "text").unwrap();
        }
        On { root, checker: Checker::default() }
    }

    fn at(&self, path: &str) -> PathBuf {
        self.root.join(path)
    }

    fn want(&mut self, folders: &[&str], files: &[&str]) {
        let paths = |of: &[&str]| of.iter().map(|path| self.at(path)).collect::<HashSet<_>>();
        let (folders, files) = (paths(folders), paths(files));
        self.checker.want(&folders, &HashSet::new(), &files);
    }

    fn mv(&self, from: &str, to: &str) {
        rename(&self.at(from), &self.at(to)).unwrap();
    }

    /// The rest of the round there is, or the whole of the next.
    fn round(&mut self) -> Changes {
        loop {
            let said = self.checker.step();
            if !self.checker.is_going() {
                return said.unwrap_or_default();
            }
            assert!(said.is_none(), "said before the round was over");
        }
    }

    /// Begin a round with these folders, in this order, and look at the first.
    fn begin_with(&mut self, order: &[&str]) {
        let left = order.iter().rev().map(|dir| Look::Folder(self.at(dir))).collect();
        let round = self.checker.start();
        self.checker.round = Some(Round { left, ..round });
        assert!(self.checker.step().is_none());
    }

    #[track_caller]
    fn assert_touched(&self, changes: &Changes, wanted: &[(&str, Touch)]) {
        let wanted: BTreeMap<PathBuf, Touch> = wanted.iter().map(|(path, touch)| (self.at(path), *touch)).collect();
        assert_eq!(changes.touched, wanted);
    }

    #[track_caller]
    fn assert_moved(&self, changes: &Changes, wanted: &[(&str, &str)]) {
        let wanted: Vec<(PathBuf, PathBuf)> = wanted.iter().map(|(from, to)| (self.at(from), self.at(to))).collect();
        assert_eq!(changes.moved, wanted);
    }
}

#[test]
fn nothing_is_said_of_what_stays_as_it_is() {
    let mut on = On::new("check-still", &["p/sub"], &["p/a", "q/open"]);
    on.want(&["p"], &["q/open"]);
    for _ in 0..3 {
        assert_eq!(on.round(), Changes::default());
    }
}

#[test]
fn what_comes_goes_and_is_written_to_in_a_shown_folder_is_said_once() {
    let mut on = On::new("check-shown", &["p/gone-too"], &["p/gone", "p/written", "p/still"]);
    on.want(&["p"], &[]);
    delete::file(&on.at("p/gone")).unwrap();
    delete::empty_dir(&on.at("p/gone-too")).unwrap();
    write(on.at("p/written"), "more text").unwrap();
    write(on.at("p/new"), "").unwrap();
    create_dir_all(on.at("p/made")).unwrap();
    let changes = on.round();
    on.assert_moved(&changes, &[]);
    on.assert_touched(
        &changes,
        &[
            ("p/gone", Touch::Deleted),
            ("p/gone-too", Touch::Deleted),
            ("p/made", Touch::Created),
            ("p/new", Touch::Created),
            ("p/written", Touch::Changed),
        ],
    );
    assert_eq!(on.round(), Changes::default());
}

/// A save that puts the old text aside is no rename, though looked at between the
/// two: one is given a while to be all there is.
#[test]
fn a_save_seen_half_done_is_not_a_rename() {
    let mut on = On::new("check-half-saved", &[], &["p/one"]);
    on.want(&["p"], &["p/one"]);
    on.round();
    on.mv("p/one", "p/one~");
    while on.checker.round.as_ref().is_none_or(|round| round.settles.is_none()) {
        assert!(on.checker.step().is_none(), "said at once");
    }
    assert!(on.checker.due().unwrap() > Instant::now(), "it waits");
    write(on.at("p/one"), "saved anew").unwrap();
    let changes = on.round();
    on.assert_moved(&changes, &[]);
    on.assert_touched(&changes, &[("p/one", Touch::Changed), ("p/one~", Touch::Created)]);
    // And one that is a rename is said to be once it has settled.
    on.mv("p/one", "p/two");
    let changes = on.round();
    on.assert_moved(&changes, &[("p/one", "p/two")]);
}

/// Only what is directly in it: a folder in it that is shut is not looked into.
#[test]
fn a_shut_folder_is_not_looked_into() {
    let mut on = On::new("check-shut", &["p/shut/deep"], &[]);
    on.want(&["p"], &[]);
    write(on.at("p/shut/new"), "").unwrap();
    write(on.at("p/shut/deep/new"), "").unwrap();
    assert_eq!(on.round(), Changes::default());
}

#[test]
fn an_open_file_is_followed_and_not_what_is_beside_it() {
    let mut on = On::new("check-open", &[], &["q/open", "q/beside"]);
    on.want(&[], &["q/open"]);
    write(on.at("q/beside"), "more text").unwrap();
    write(on.at("q/new"), "").unwrap();
    assert_eq!(on.round(), Changes::default());
    write(on.at("q/open"), "more text").unwrap();
    let changes = on.round();
    on.assert_touched(&changes, &[("q/open", Touch::Changed)]);
    delete::file(&on.at("q/open")).unwrap();
    let changes = on.round();
    on.assert_moved(&changes, &[]);
    on.assert_touched(&changes, &[("q/open", Touch::Deleted)]);
    write(on.at("q/open"), "back").unwrap();
    let changes = on.round();
    on.assert_touched(&changes, &[("q/open", Touch::Created)]);
}

/// A file being written to through a handle that stays open is what a log is.
#[test]
fn an_open_file_is_followed_while_another_program_holds_it() {
    use std::io::Write;
    let mut on = On::new("check-held", &[], &["p/log"]);
    on.want(&["p"], &["p/log"]);
    let mut held = std::fs::OpenOptions::new().append(true).open(on.at("p/log")).unwrap();
    held.write_all(b"a line").unwrap();
    let changes = on.round();
    on.assert_touched(&changes, &[("p/log", Touch::Changed)]);
}

#[test]
fn a_new_name_in_a_shown_folder_is_a_move() {
    let mut on = On::new("check-renamed", &["p", "q"], &["p/a", "p/across"]);
    on.want(&["p", "q"], &[]);
    on.mv("p/a", "p/b");
    on.mv("p/across", "q/other");
    let changes = on.round();
    on.assert_moved(&changes, &[("p/a", "p/b"), ("p/across", "q/other")]);
    on.assert_touched(
        &changes,
        &[
            ("p/a", Touch::Deleted),
            ("p/across", Touch::Deleted),
            ("p/b", Touch::Created),
            ("q/other", Touch::Created),
        ],
    );
}

/// One folder is looked at before the move and the other after, whichever.
#[test]
fn a_move_in_the_middle_of_a_round_is_still_a_move() {
    for first in ["p", "q"] {
        let other = if first == "p" { "q" } else { "p" };
        let mut on = On::new(&format!("check-between-{first}"), &["p/dir", "q"], &[]);
        on.want(&["p", "q", "p/dir"], &[]);
        on.begin_with(&[first, other, "p/dir"]);
        on.mv("p/dir", "q/dir");
        let mut moved = on.round().moved;
        moved.extend(on.round().moved);
        assert_eq!(moved, [(on.at("p/dir"), on.at("q/dir"))], "{first} first");
        assert_eq!(on.round(), Changes::default());
    }
}

/// It is one move, and what is open in it is where it is in the folder.
#[test]
fn a_renamed_folder_takes_what_is_in_it_along() {
    let mut on = On::new("check-folder", &["p/a/b"], &["p/a/open", "p/a/b/deep"]);
    on.want(&["p", "p/a", "p/a/b"], &["p/a/open", "p/a/b/deep"]);
    on.mv("p/a", "p/z");
    let changes = on.round();
    on.assert_moved(&changes, &[("p/a", "p/z")]);
    for (path, touch) in [("p/a", Touch::Deleted), ("p/z", Touch::Created)] {
        assert_eq!(changes.touched.get(&on.at(path)), Some(&touch), "{path}");
    }
    // As it is asked for once the move is known.
    on.want(&["p", "p/z", "p/z/b"], &["p/z/open", "p/z/b/deep"]);
    assert_eq!(on.round(), Changes::default());
    write(on.at("p/z/b/new"), "").unwrap();
    let changes = on.round();
    on.assert_touched(&changes, &[("p/z/b/new", Touch::Created)]);
}

/// Saving by putting the old text aside, or by writing beside it and renaming
/// over it, leaves the file where it was.
#[test]
fn a_save_through_another_file_moves_nothing_away() {
    let mut on = On::new("check-saves", &[], &["p/aside", "p/over"]);
    on.want(&["p"], &["p/aside", "p/over"]);
    on.mv("p/aside", "p/aside~");
    write(on.at("p/aside"), "new text").unwrap();
    write(on.at("p/over.tmp"), "new text").unwrap();
    on.mv("p/over.tmp", "p/over");
    let changes = on.round();
    on.assert_moved(&changes, &[]);
    on.assert_touched(&changes, &[("p/aside", Touch::Changed), ("p/aside~", Touch::Created), ("p/over", Touch::Changed)]);
}

/// Windows replaces a file by putting it aside for an instant, and a look in
/// that instant takes nothing for moved.
#[test]
fn a_file_being_replaced_has_not_moved() {
    let mut on = On::new("check-replaced", &[], &["p/open", "p/shown", "q/open"]);
    on.want(&["p"], &["p/open", "q/open"]);
    let files = ["p/open", "p/shown", "q/open"];
    for file in files {
        on.mv(file, &format!("{file}~RF7a074.TMP"));
    }
    let changes = on.round();
    on.assert_moved(&changes, &[]);
    for file in files {
        write(on.at(file), "new text").unwrap();
        delete::file(&on.at(&format!("{file}~RF7a074.TMP"))).unwrap();
    }
    let changes = on.round();
    on.assert_moved(&changes, &[]);
    for file in files {
        assert_eq!(changes.touched.get(&on.at(file)), Some(&Touch::Created), "{file}");
    }
    // Somebody's own file of nearly that name is one.
    on.mv("p/open", "p/open~RFC 822.TMP");
    let changes = on.round();
    on.assert_moved(&changes, &[("p/open", "p/open~RFC 822.TMP")]);
}

/// Another name for the same file was there all along: nothing moved to it.
#[test]
fn a_deleted_name_of_a_file_with_two_is_deleted() {
    let mut on = On::new("check-links", &[], &["p/a"]);
    std::fs::hard_link(on.at("p/a"), on.at("p/b")).unwrap();
    on.want(&["p"], &["p/a"]);
    delete::file(&on.at("p/a")).unwrap();
    let changes = on.round();
    on.assert_moved(&changes, &[]);
    assert_eq!(changes.touched.get(&on.at("p/a")), Some(&Touch::Deleted));
}

#[test]
fn a_folder_that_goes_and_comes_back_is_said_and_followed() {
    let mut on = On::new("check-back", &["p/a"], &["p/a/old"]);
    on.want(&["p/a", "never"], &[]);
    on.mv("p/a", "trash");
    let changes = on.round();
    on.assert_moved(&changes, &[]);
    on.assert_touched(&changes, &[("p/a", Touch::Deleted)]);
    create_dir_all(on.at("p/a")).unwrap();
    create_dir_all(on.at("never")).unwrap();
    let changes = on.round();
    on.assert_touched(&changes, &[("never", Touch::Created), ("p/a", Touch::Created)]);
    write(on.at("p/a/new"), "").unwrap();
    let changes = on.round();
    on.assert_touched(&changes, &[("p/a/new", Touch::Created)]);
}

/// Another folder under the same name, with nothing seen in between.
#[test]
fn a_folder_replaced_at_once_is_said() {
    let mut on = On::new("check-replaced", &["p/a", "next"], &["p/a/old", "next/new"]);
    on.want(&["p", "p/a"], &[]);
    on.mv("p/a", "trash");
    on.mv("next", "p/a");
    let changes = on.round();
    on.assert_touched(&changes, &[("p/a", Touch::Changed), ("p/a/new", Touch::Created), ("p/a/old", Touch::Deleted)]);
}

/// A refusal says nothing of the file, and least of all that it is gone.
#[test]
fn a_disk_that_cannot_say_is_not_believed() {
    use std::io::{Error, ErrorKind};
    assert!(answered::<()>(Err(Error::from(ErrorKind::PermissionDenied))).is_none());
    assert!(answered::<()>(Err(Error::from(ErrorKind::TimedOut))).is_none());
    assert_eq!(answered::<()>(Err(Error::from(ErrorKind::NotFound))), Some(None));
    assert_eq!(answered(Ok(1)), Some(Some(1)));
}

#[test]
fn what_is_no_longer_wanted_is_dropped_in_the_middle_of_a_round() {
    let mut on = On::new("check-dropped", &["p", "q"], &[]);
    on.want(&["p", "q"], &[]);
    on.begin_with(&["p", "q"]);
    write(on.at("q/new"), "").unwrap();
    on.want(&["p"], &[]);
    assert_eq!(on.round(), Changes::default());
    on.want(&[], &[]);
    assert_eq!(on.checker.due(), None, "there is nothing to look at");
}

/// Asking for one thing more does not lose what happened to the others.
#[test]
fn what_is_wanted_already_keeps_what_was_seen_of_it() {
    let mut on = On::new("check-kept", &["p", "q"], &[]);
    on.want(&["p"], &[]);
    write(on.at("p/new"), "").unwrap();
    write(on.at("q/there"), "").unwrap();
    on.want(&["p", "q"], &[]);
    let changes = on.round();
    on.assert_touched(&changes, &[("p/new", Touch::Created)]);
}

#[test]
fn rounds_are_further_apart_when_slow_or_nobody_is_here() {
    let mut checker = Checker::default();
    assert_eq!(checker.rest(Duration::ZERO), HERE);
    assert_eq!(checker.rest(HERE), HERE * REST);
    assert_eq!(checker.rest(LONGEST), LONGEST);
    checker.attend(false);
    assert_eq!(checker.rest(Duration::ZERO), AWAY);
}

#[test]
fn coming_back_looks_at_once() {
    let mut on = On::new("check-returned", &["p"], &[]);
    on.want(&["p"], &[]);
    on.checker.attend(false);
    on.round();
    assert!(on.checker.due().unwrap() > Instant::now() + HERE);
    on.checker.attend(true);
    assert!(on.checker.due().unwrap() <= Instant::now());
}

#[test]
fn nothing_is_looked_at_while_paused() {
    let mut on = On::new("check-paused", &["p", "q"], &[]);
    on.want(&["p", "q"], &[]);
    let far = || Instant::now() + LONGEST - HERE;
    // In the middle of a round, and with somebody coming back.
    on.begin_with(&["p", "q"]);
    on.checker.pause();
    assert!(on.checker.due().unwrap() > far());
    on.checker.attend(true);
    assert!(on.checker.due().unwrap() > far());
    // One that goes on and on is looked past now and then.
    on.round();
    assert!(on.checker.due().unwrap() > far());
    on.checker.resume();
    assert!(on.checker.due().unwrap() <= Instant::now());
}

/// Where a watcher says where to look, what it said meanwhile waits too, and
/// then everything is looked at: it may have missed some of it.
#[test]
fn one_that_is_told_looks_at_all_when_the_pause_is_over() {
    let mut on = On::new("check-told-paused", &["p", "q"], &[]);
    on.checker = Checker::told();
    on.want(&["p", "q"], &[]);
    on.checker.pause();
    for name in ["p/told", "q/missed"] {
        write(on.at(name), "").unwrap();
    }
    on.checker.tell(HashSet::from([on.at("p/told")]));
    assert!(on.checker.due().unwrap() > Instant::now() + LONGEST - HERE);
    on.checker.resume();
    assert!(on.checker.due().unwrap() <= Instant::now());
    let changes = on.round();
    on.assert_touched(&changes, &[("p/told", Touch::Created), ("q/missed", Touch::Created)]);
    assert_eq!(on.checker.due(), None, "and rests");
}

/// What changes behind a round is not left until the round after next.
#[test]
fn a_hurry_in_the_middle_of_a_round_is_another_round() {
    let mut on = On::new("check-hurried", &["p", "q"], &[]);
    on.want(&["p", "q"], &[]);
    on.begin_with(&["p", "q"]);
    write(on.at("p/new"), "").unwrap();
    on.checker.hurry();
    assert_eq!(on.round(), Changes::default());
    assert!(on.checker.due().unwrap() <= Instant::now());
    let changes = on.round();
    on.assert_touched(&changes, &[("p/new", Touch::Created)]);
    assert!(on.checker.due().unwrap() > Instant::now(), "and only one");
}

/// More than one buffer of names, and names that are not ASCII: each file is
/// the same one asked by its folder and asked itself.
#[test]
fn a_folder_says_of_each_file_what_the_file_does() {
    let on = On::new("check-many", &["p/sub"], &[]);
    let names: Vec<String> = (0..1500).map(|n| format!("{n}-né-日本-{}", "x".repeat(60))).collect();
    for name in &names {
        write(on.at("p").join(name), "text").unwrap();
    }
    let listing = disk::list(&on.at("p"), |_, _| true).unwrap();
    assert_eq!(listing.entries.len(), names.len() + 1);
    assert_eq!(listing.id, disk::stamp(&on.at("p")).unwrap().id);
    for name in names.iter().map(String::as_str).chain(["sub"]) {
        let asked = disk::stamp(&on.at("p").join(name)).unwrap();
        assert!(asked.id.is_some());
        assert_eq!(listing.entries.get(std::ffi::OsStr::new(name)), Some(&asked), "{name}");
    }
    let different: HashSet<Id> = listing.entries.values().filter_map(|stamp| stamp.id).collect();
    assert_eq!(different.len(), listing.entries.len());
}

/// What this is for. Nothing is open under them between two steps, and a round
/// is going meanwhile.
#[test]
fn shown_folders_can_be_renamed_by_anybody() {
    let mut on = On::new("check-free", &["p/a/b/c"], &["p/a/b/open"]);
    on.want(&["p", "p/a", "p/a/b", "p/a/b/c"], &["p/a/b/open"]);
    on.begin_with(&["p/a/b/c", "p/a/b", "p/a", "p"]);
    // Not `testing::rename`, which tries again.
    std::fs::rename(on.at("p/a"), on.at("p/z")).unwrap();
    std::fs::rename(on.at("p"), on.at("q")).unwrap();
}

/// It is where it went, not where its folder did; and its folder is first, so
/// whoever follows them has it in there by the second.
#[test]
fn a_file_taken_out_of_a_renamed_folder_is_followed_out_of_it() {
    let mut on = On::new("check-taken-out", &["p/a"], &["p/a/open", "p/a/stays"]);
    on.want(&["p", "p/a"], &["p/a/open", "p/a/stays"]);
    on.mv("p/a", "p/z");
    on.mv("p/z/open", "p/out");
    let changes = on.round();
    on.assert_moved(&changes, &[("p/a", "p/z"), ("p/z/open", "p/out")]);
}

/// Moved again before anybody asks for it under the name it was given: whether
/// that is seen in rounds before it is asked for, in the one going on then or
/// after, and with something else asked for in between.
#[test]
fn a_file_that_moves_on_before_it_is_asked_for_is_still_followed() {
    for case in ["before", "during", "after"] {
        let mut on = On::new(&format!("check-moves-on-{case}"), &["p/a"], &["p/a/open", "p/other"]);
        on.want(&["p", "p/a"], &["p/a/open"]);
        on.mv("p/a", "p/z");
        let changes = on.round();
        on.assert_moved(&changes, &[("p/a", "p/z")]);
        on.mv("p/z/open", "p/out");
        match case {
            "before" => {
                on.round();
                on.want(&["p", "p/a"], &["p/a/open", "p/other"]);
                on.round();
            }
            "during" => on.begin_with(&["p"]),
            _ => {}
        }
        on.want(&["p", "p/z"], &["p/z/open"]);
        let changes = on.round();
        on.assert_moved(&changes, &[("p/z/open", "p/out")]);
        on.want(&["p", "p/z"], &["p/out"]);
        assert_eq!(on.round(), Changes::default(), "{case}");
        assert!(on.checker.followed.is_empty(), "{case}");
    }
}

/// Its folder is given its old name back before anybody asks.
#[test]
fn a_file_whose_folder_goes_back_is_followed_back() {
    let mut on = On::new("check-goes-back", &["p/a"], &["p/a/open"]);
    on.want(&["p", "p/a"], &["p/a/open"]);
    on.mv("p/a", "p/z");
    on.round();
    on.mv("p/z", "p/a");
    on.want(&["p", "p/z"], &["p/z/open"]);
    let changes = on.round();
    on.assert_moved(&changes, &[("p/z", "p/a")]);
    on.want(&["p", "p/a"], &["p/a/open"]);
    assert_eq!(on.round(), Changes::default());
}

/// Its tab closed before anybody asks, nothing is kept of it.
#[test]
fn a_file_nobody_asks_for_again_is_forgotten() {
    let mut on = On::new("check-forgotten", &["p/a"], &["p/a/open"]);
    on.want(&["p", "p/a"], &["p/a/open"]);
    on.mv("p/a", "p/z");
    on.round();
    assert!(!on.checker.followed.is_empty());
    on.want(&["p"], &[]);
    assert!(on.checker.followed.is_empty());
    assert_eq!(on.round(), Changes::default());
}

/// Written to in that same moment, it is another text.
#[test]
fn a_file_written_to_before_it_is_asked_for_is_said_to_have_changed() {
    let mut on = On::new("check-written-between", &["p/a"], &["p/a/open"]);
    on.want(&["p", "p/a"], &["p/a/open"]);
    on.mv("p/a", "p/z");
    on.round();
    write(on.at("p/z/open"), "more text").unwrap();
    on.want(&["p"], &["p/z/open"]);
    let changes = on.round();
    on.assert_touched(&changes, &[("p/z/open", Touch::Changed)]);
}

/// Deleted from a folder that was renamed, it is nowhere.
#[test]
fn a_file_deleted_in_a_renamed_folder_is_deleted() {
    let mut on = On::new("check-deleted-within", &["p/a"], &["p/a/open"]);
    on.want(&["p", "p/a"], &["p/a/open"]);
    on.mv("p/a", "p/z");
    delete::file(&on.at("p/z/open")).unwrap();
    let changes = on.round();
    on.assert_moved(&changes, &[("p/a", "p/z")]);
    assert_eq!(changes.touched.get(&on.at("p/z/open")), None);
}

#[test]
fn files_that_swap_names_are_changed_and_not_moved() {
    let mut on = On::new("check-swapped", &[], &["p/a", "p/b"]);
    on.want(&["p"], &["p/a", "p/b"]);
    on.mv("p/a", "p/c");
    on.mv("p/b", "p/a");
    on.mv("p/c", "p/b");
    let changes = on.round();
    on.assert_moved(&changes, &[]);
    on.assert_touched(&changes, &[("p/a", Touch::Changed), ("p/b", Touch::Changed)]);
}

/// The one open is the log, whichever file is behind the name.
#[test]
fn a_rotated_log_is_still_the_log() {
    let mut on = On::new("check-rotated", &[], &["p/log", "p/log.1"]);
    on.want(&["p"], &["p/log"]);
    on.mv("p/log.1", "p/log.2");
    on.mv("p/log", "p/log.1");
    write(on.at("p/log"), "").unwrap();
    let changes = on.round();
    on.assert_moved(&changes, &[]);
    assert_eq!(changes.touched.get(&on.at("p/log")), Some(&Touch::Changed));
}

#[test]
fn what_is_moved_away_and_back_was_never_gone() {
    let mut on = On::new("check-there-and-back", &["p/a"], &["p/a/open"]);
    on.want(&["p", "p/a"], &["p/a/open"]);
    on.mv("p/a", "p/b");
    on.mv("p/b", "p/a");
    assert_eq!(on.round(), Changes::default());
}

/// Put back from a copy, a file is older than it was, and as long.
#[test]
fn an_older_file_of_the_same_size_is_another_text() {
    let mut on = On::new("check-older", &[], &["p/open"]);
    on.want(&["p"], &["p/open"]);
    let file = std::fs::OpenOptions::new().write(true).open(on.at("p/open")).unwrap();
    file.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_000)).unwrap();
    drop(file);
    let changes = on.round();
    on.assert_touched(&changes, &[("p/open", Touch::Changed)]);
}

#[test]
fn a_shown_folder_that_became_a_file_is_a_folder_gone() {
    let mut on = On::new("check-other-kind", &["p/a/in"], &["p/b"]);
    on.want(&["p", "p/a"], &[]);
    delete::dir_all(&on.at("p/a")).unwrap();
    delete::file(&on.at("p/b")).unwrap();
    write(on.at("p/a"), "text").unwrap();
    create_dir_all(on.at("p/b")).unwrap();
    let changes = on.round();
    on.assert_moved(&changes, &[]);
    assert_ne!(changes.touched.get(&on.at("p/a")), None);
    assert_eq!(changes.touched.get(&on.at("p/b")), Some(&Touch::Changed));
    assert!(on.checker.folders[&on.at("p/a")].is_none());
    assert_eq!(on.round(), Changes::default());
}

#[test]
fn an_open_file_deleted_with_its_folder_is_deleted() {
    let mut on = On::new("check-with-folder", &["p/a"], &["p/a/open"]);
    on.want(&["p", "p/a"], &["p/a/open"]);
    delete::dir_all(&on.at("p/a")).unwrap();
    let changes = on.round();
    on.assert_moved(&changes, &[]);
    on.assert_touched(&changes, &[("p/a", Touch::Deleted), ("p/a/open", Touch::Deleted)]);
}

/// Many at once: a selection dragged from one folder to another.
#[test]
fn a_thousand_files_moved_together_are_each_followed() {
    let mut on = On::new("check-thousand", &["p", "q"], &[]);
    let names: Vec<String> = (0..1000).map(|n| format!("{n:04}")).collect();
    for name in &names {
        write(on.at("p").join(name), "").unwrap();
    }
    on.want(&["p", "q"], &[]);
    for name in &names {
        rename(&on.at("p").join(name), &on.at("q").join(name)).unwrap();
    }
    let wanted: Vec<_> = names.iter().map(|name| (on.at("p").join(name), on.at("q").join(name))).collect();
    assert_eq!(on.round().moved, wanted);
}

/// It came once it had been looked for, was read, and went before the next round.
#[test]
fn a_folder_read_since_it_was_looked_at_is_seen_to_go() {
    let mut on = On::new("check-caught-up", &[], &[]);
    on.want(&["p"], &[]);
    create_dir_all(on.at("p")).unwrap();
    on.checker.catch_up(&on.root.join("p"));
    delete::dir_all(&on.at("p")).unwrap();
    let changes = on.round();
    on.assert_touched(&changes, &[("p", Touch::Deleted)]);
}

/// A name need not be text, but on a Mac's own disks.
#[cfg(not(target_os = "macos"))]
#[test]
fn a_name_that_is_not_unicode_is_followed() {
    #[cfg(unix)]
    let name: OsString = std::os::unix::ffi::OsStringExt::from_vec(vec![b'a', 0xff]);
    #[cfg(windows)]
    let name: OsString = std::os::windows::ffi::OsStringExt::from_wide(&[0x61, 0xd800]);
    let mut on = On::new("check-not-text", &["p"], &["p/a"]);
    on.want(&["p"], &[]);
    let to = on.at("p").join(name);
    rename(&on.at("p/a"), &to).unwrap();
    assert_eq!(on.round().moved, [(on.at("p/a"), to)]);
}

/// Unreadable for now is not deleted: nobody's tab is to say that it is.
#[cfg(unix)]
#[test]
fn a_folder_that_may_not_be_read_is_not_gone() {
    use std::os::unix::fs::PermissionsExt;
    let mut on = On::new("check-forbidden", &["p"], &["p/open"]);
    on.want(&["p"], &["p/open"]);
    let allow = |mode| std::fs::set_permissions(on.root.join("p"), std::fs::Permissions::from_mode(mode)).unwrap();
    allow(0o000);
    let changes = on.checker.step();
    let changes = changes.unwrap_or_else(|| loop {
        let said = on.checker.step();
        if !on.checker.is_going() {
            break said.unwrap_or_default();
        }
    });
    allow(0o755);
    assert_eq!(changes, Changes::default());
    write(on.at("p/new"), "").unwrap();
    let changes = on.round();
    on.assert_touched(&changes, &[("p/new", Touch::Created)]);
}

/// A folder shown through a link is what the link leads to now. The file open
/// through it is where it always was, which a Mac can say and Linux cannot.
#[cfg(unix)]
#[test]
fn a_link_led_elsewhere_shows_what_is_there() {
    use std::os::unix::fs::symlink;
    let mut on = On::new("check-link", &["p", "one", "two"], &["one/a", "two/b"]);
    symlink(on.at("one"), on.at("p/link")).unwrap();
    on.want(&["p", "p/link"], &["p/link/a"]);
    delete::file(&on.at("p/link")).unwrap();
    symlink(on.at("two"), on.at("p/link")).unwrap();
    let changes = on.round();
    let mut touched = vec![("p/link", Touch::Changed), ("p/link/a", Touch::Deleted), ("p/link/b", Touch::Created)];
    if cfg!(target_os = "macos") {
        on.assert_moved(&changes, &[("p/link/a", "one/a")]);
        touched.push(("one/a", Touch::Created));
    } else {
        on.assert_moved(&changes, &[]);
    }
    on.assert_touched(&changes, &touched);
}

/// Where Linux cannot follow a file: to a folder nobody looks at.
#[cfg(any(windows, target_os = "macos"))]
mod elsewhere {
    use super::*;

    #[test]
    fn an_open_file_is_followed_anywhere_on_its_disk() {
        let deep = format!("far/{}/{}", "d".repeat(200), "e".repeat(200));
        let mut on = On::new("check-anywhere", &[&deep, "p"], &["p/open", "p/a/inside", "p/shut"]);
        on.want(&["p"], &["p/open", "p/a/inside"]);
        let to = format!("{deep}/{}", "f".repeat(200));
        on.mv("p/open", &to);
        on.mv("p/a", "far/a");
        on.mv("p/shut", "far/shut");
        let changes = on.round();
        // The name opening it there would give it, which this long is another.
        let to = crate::disk::real(&on.at(&to)).unwrap();
        // A folder and a file nobody has open are only gone from where they were.
        assert_eq!(changes.moved, [(on.at("p/a/inside"), on.at("far/a/inside")), (on.at("p/open"), to.clone())]);
        assert_eq!(changes.touched.get(&to), Some(&Touch::Created));
        assert_eq!(changes.touched.get(&on.at("p/shut")), Some(&Touch::Deleted));
    }

    /// The old name still finds it, and it has another all the same.
    #[test]
    fn a_name_that_changes_only_its_capitals_is_a_move() {
        let mut on = On::new("check-capitals", &["p/dir"], &["p/open", "p/dir/inside"]);
        on.want(&["p", "p/dir"], &["p/open", "p/dir/inside"]);
        on.mv("p/open", "p/Open");
        on.mv("p/dir", "p/Dir");
        let changes = on.round();
        on.assert_moved(&changes, &[("p/dir", "p/Dir"), ("p/open", "p/Open")]);
        assert_eq!(on.round(), Changes::default());
    }

    /// A program that lets nobody else at its file does not make it gone.
    #[cfg(windows)]
    #[test]
    fn a_file_nobody_else_may_open_is_still_followed() {
        use std::io::Write;
        use std::os::windows::fs::OpenOptionsExt;
        let mut on = On::new("check-exclusive", &[], &["p/open"]);
        on.want(&[], &["p/open"]);
        let mut held = std::fs::OpenOptions::new().append(true).share_mode(0).open(on.at("p/open")).unwrap();
        assert_eq!(on.round(), Changes::default());
        held.write_all(b"more").unwrap();
        let changes = on.round();
        on.assert_touched(&changes, &[("p/open", Touch::Changed)]);
    }

    /// A drive has nothing above it, and is a folder like another.
    #[cfg(windows)]
    #[test]
    fn a_whole_drive_can_be_shown() {
        let drive = PathBuf::from(format!("{}\\", std::env::var("SystemDrive").unwrap()));
        let listing = disk::list(&drive, |_, _| true).unwrap();
        assert!(listing.id.is_some());
        assert!(listing.entries.keys().any(|name| name.eq_ignore_ascii_case("windows")));
    }

    #[cfg(windows)]
    #[test]
    fn a_file_in_the_recycle_bin_is_deleted() {
        let mut on = On::new("check-bin", &["$RECYCLE.BIN/S-1"], &["p/open"]);
        on.want(&[], &["p/open"]);
        on.mv("p/open", "$RECYCLE.BIN/S-1/$R1");
        let changes = on.round();
        on.assert_moved(&changes, &[]);
        on.assert_touched(&changes, &[("p/open", Touch::Deleted)]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_file_in_a_disks_trash_is_deleted() {
        let mut on = On::new("check-trash", &[".Trashes/501"], &["p/open"]);
        on.want(&[], &["p/open"]);
        on.mv("p/open", ".Trashes/501/open");
        let changes = on.round();
        on.assert_moved(&changes, &[]);
        on.assert_touched(&changes, &[("p/open", Touch::Deleted)]);
    }

    #[test]
    fn a_file_with_another_name_is_not_followed_to_it() {
        let mut on = On::new("check-other-name", &["far"], &["p/open"]);
        std::fs::hard_link(on.at("p/open"), on.at("far/twin")).unwrap();
        on.want(&[], &["p/open"]);
        delete::file(&on.at("p/open")).unwrap();
        let changes = on.round();
        on.assert_moved(&changes, &[]);
    }
}

/// What a round costs, with the folders a sidebar may have open. The numbers
/// are for `HERE` and `REST`, and only those of a Windows are.
#[test]
#[ignore = "a measurement: `make bench-check`"]
fn what_a_check_costs() {
    const EACH: usize = 50;
    println!("folders of {EACH} files; the first look, then a round (median of 21)");
    for folders in [10, 100, 500] {
        let root = crate::testing::temp_path("check-cost");
        let wanted: HashSet<PathBuf> = (0..folders).map(|n| root.join(format!("folder-{n}"))).collect();
        for dir in &wanted {
            create_dir_all(dir).unwrap();
            for file in 0..EACH {
                write(dir.join(format!("file-{file}.rs")), "text").unwrap();
            }
        }
        let open: HashSet<PathBuf> = wanted.iter().take(20).map(|dir| dir.join("file-0.rs")).collect();
        let mut on = On { root, checker: Checker::default() };
        let started = Instant::now();
        on.checker.want(&wanted, &HashSet::new(), &open);
        let first = started.elapsed();
        let mut rounds: Vec<Duration> = (0..21)
            .map(|_| {
                let started = Instant::now();
                assert_eq!(on.round(), Changes::default());
                started.elapsed()
            })
            .collect();
        rounds.sort();
        println!("{folders:>4} folders, {:>2} open files: {first:>10.2?} {:>10.2?}", open.len(), rounds[10]);
    }
    let dir = crate::testing::temp_path("check-cost-huge");
    create_dir_all(&dir).unwrap();
    for file in 0..10_000 {
        write(dir.join(format!("file-{file}.rs")), "").unwrap();
    }
    let started = Instant::now();
    for _ in 0..10 {
        disk::list(&dir, |_, _| true).unwrap();
    }
    println!("one folder of 10000 files: {:.2?}", started.elapsed() / 10);
}

/// A folder followed for the projects in it is not asked about its other files,
/// and nothing is lost or made up when the sidebar shows it, or no longer does.
#[test]
fn a_folder_followed_for_its_projects_tells_of_those() {
    let mut on = On::new("check-marks", &["p/dir"], &["p/notes.txt", "p/package.json"]);
    let (p, none) = (HashSet::from([on.at("p")]), HashSet::new());
    on.checker.want(&none, &p, &none);
    let listed = |on: &On| {
        let mut names: Vec<_> = on.checker.folders[&on.at("p")].as_ref().unwrap().entries.keys().cloned().collect();
        names.sort();
        names
    };
    assert_eq!(listed(&on), ["dir", "package.json"]);
    crate::workers::delete::file(&on.at("p/package.json")).unwrap();
    write(on.at("p/more.txt"), "text").unwrap();
    on.checker.want(&p, &none, &none);
    assert_eq!(listed(&on), ["dir", "more.txt", "notes.txt", "package.json"], "what went is still to be told of");
    on.checker.want(&none, &p, &none);
    assert_eq!(listed(&on), ["dir", "package.json"]);
}
