"""Break the code, see that its tests notice, and put it back. Temporary.

  breaks.py tests SET     breaks.py desktop SET HAND-ARGS   breaks.py apply|restore SET
"""
import pathlib, re, subprocess, sys

D = "src/disk.rs"; FS = "src/workers/fs.rs"; MAC = "src/app/on_macos.rs"; OSM = "src/workers/os/macos.rs"; OS = "src/workers/os.rs"
# set, file, what is there, what is put there, the tests or checks that must fail
BREAKS = [
    ("linux", FS, "    if is_one(from, to) {\n        return Err(std::io::Error::other(format!(\"{} is the same file\"", "    if false {\n        return Err(std::io::Error::other(format!(\"{} is the same file\"", ["a_file_copied_onto_itself_is_left_whole"]),
    ("linux", OS, "crate::disk::is_one(folder, dir)", "folder == dir", ["every_cut_copy_and_paste_between_the_desktop_the_sidebar_and_the_text"]),
    ("linux", "src/state/haystack.rs", "ComposingNormalizerBorrowed::new_nfc().normalize(name)", "{ let _ = ComposingNormalizerBorrowed::new_nfc(); Cow::Borrowed(name) }", ["a_name_matches_however_its_accents_are_written", "a_file_is_found_however_its_accents_are_written"]),
    ("linux", "src/state/files.rs", "is_back = std::mem::take(&mut doc.gone) && disk.is_some() && doc.disk == disk;", "is_back = std::mem::take(&mut doc.gone) && disk.is_none();", ["a_file_that_comes_back_as_it_was_is_no_question"]),
    ("linux", "src/workers/check.rs", "        let is_going = self.is_going();\n        let mut round", "        if true { return; }\n        let is_going = self.is_going();\n        let mut round", ["a_folder_read_since_it_was_looked_at_is_seen_to_go"]),
    ("linux", "install.sh", 'missing="$missing $tool"', ":", ["the_installer_says_what_is_missing"]),
    ("linux", "tools/budget.sh", "kill TERM => -$child", "kill TERM => $child", ["a_budget_is_kept_without_timeout"]),
    ("linux2", D, "    drop(open);\n    let beside", "    if true { return through(&std::fs::File::create(&target)?, &write); }\n    drop(open);\n    let beside", ["a_file_two_programs_replace_at_once_is_one_of_their_texts"]),
    ("linux2", FS, "    let _ = actions.send(Action::PathMoved { from: from.to_path_buf(), to: to.to_path_buf() });\n", "", ["a_file_of_any_name_is_opened_saved_copied_and_moved"]),

    ("a", MAC, "    if files.rlim_cur < most {", "    if files.rlim_cur > most {", ["many_files_may_be_open"]),
    ("a", MAC, "    unsafe { NSUserDefaults::standardUserDefaults().registerDefaults(&ours) };", "    if ours.count() == usize::MAX { unsafe { NSUserDefaults::standardUserDefaults().registerDefaults(&ours) } };", ["what_an_editor_does_not_want_is_off"]),
    ("a", MAC, ".args([title, text]);\n    if let Err", ".args([title, \"\"]);\n    let _ = text;\n    if let Err", ["what_kept_a_window_from_opening_is_said"]),
    ("a", D, "    file.set_times(std::fs::FileTimes::new().set_created(held.created()?))?;", "", ["what_finder_shows_of_a_file_survives"]),
    ("a", D, "        Err(why) if matches!(why.raw_os_error(), Some(libc::ENOTSUP", "        Err(why) if false && matches!(why.raw_os_error(), Some(libc::ENOTSUP", ["a_disk_that_cannot_empty_its_memory_is_written_to"]),
    ("a", D, "    if let Some(short) = from_the_root(&real).filter(|short| is_one(short, &real)) {", "    if let Some(short) = from_the_root(&real).filter(|short| false && is_one(short, &real)) {", ["a_file_in_a_linked_folder_of_the_system_is_one"]),
    ("a", "assets/shortcuts/keymap-macos.json", '  { "keys": "cmd+h", "command": "none" },\n', '  { "keys": "cmd+h", "command": "find" },\n', ["no_command_is_on_a_chord_the_system_takes"]),
    ("a", "assets/shortcuts/keymap-macos.json", '  { "keys": "cmd+m", "command": "minimize_window" },\n', "", ["a_macs_own_chords_do_what_they_do_elsewhere"]),
    ("a", "src/workers/delete.rs", '    on_root.strip_prefix("/private")', '    on_root.strip_prefix("/none")', ["a_macs_folders_are_protected_by_each_of_their_names"]),
    ("a", FS, "        crate::disk::copy_attributes(&std::fs::File::open(from)?, &std::fs::File::open(to)?, libc::COPYFILE_ACL)?;", "", ["a_copy_keeps_the_tags_and_the_dates"]),
    ("a", OSM, "    match said.status.success() {", "    match said.status.success() || true {", ["what_nothing_opens_is_said"]),
    ("a", OSM, "    if files_on(board).is_some_and(|(cut, ours)| cut && ", "    if files_on(board).is_some_and(|(cut, ours)| !cut && ", ["a_cut_is_spent_by_pasting_it"]),
    ("a", OSM, "url.filePathURL()?.path()", "url.path()", ["what_others_put_there_is_read"]),
    ("a", OSM, "            if cut {\n                is_put", "            if !cut {\n                is_put", ["files_go_there_and_back"]),
    ("a", OSM, "        bar.removeItem(&held);", "        let _ = (&bar, &held);", ["the_edit_menu_is_there_only_with_a_dialog"]),
    ("a", "src/workers/program.rs", 'b"libxcselect"', 'b"libSystem"', ["what_only_offers_apples_tools_is_told_from_a_program"]),
    ("a", "src/workers/disks.rs", "disk.f_flags & libc::MNT_LOCAL as u32 == 0", "disk.f_flags & libc::MNT_LOCAL as u32 == u32::MAX", ["a_mac_says_which_disks_are_its_own"]),
    ("a", "src/workers/check/disk.rs", '|| part.as_os_str() == ".Trashes"', "", ["a_file_in_a_disks_trash_is_deleted"]),
    ("a", "install.sh", 'missing=" make cc"', ":", ["the_installer_says_what_is_missing"]),
    ("lang", "src/workers/program.rs", '        command.env("LC_CTYPE", "UTF-8");', "        let _ = &mut command;", ["a_program_is_told_that_text_is_utf8"]),

    ("b", D, "            if *is_apart.get_or_insert_with(answers) {", "            if false && *is_apart.get_or_insert_with(answers) {", ["a_file_is_one_on_every_kind_of_disk", "what_others_do_is_seen_on_every_kind_of_disk"]),
    ("b", "src/workers/delete.rs", "    trash.delete(path)", "    let _ = trash; any(path).map_err(|why| trash::Error::Unknown { description: why.to_string() })", ["what_is_deleted_is_in_the_trash_or_where_it_was"]),
    ("b", D, "matches!(why.kind(), io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded)", "false && why.kind() == io::ErrorKind::StorageFull", ["a_save_is_whole_on_every_kind_of_disk"]),
    ("b", FS, "            copy_path(from, to, copying)?;\n", "            let _ = copy_path(from, to, copying);\n", ["a_folder_moves_to_another_disk_whole_or_not_at_all"]),
    ("b", "src/state/files.rs", "is_back = std::mem::take(&mut doc.gone) && disk.is_some() && doc.disk == disk;", "is_back = std::mem::take(&mut doc.gone) && disk.is_none();", ["a_disk_taken_out_takes_no_text_with_it"]),
    ("b", FS, ".write(true).create_new(true).open(path)", ".write(true).create(true).truncate(true).open(path)", ["a_name_taken_in_other_letters_is_taken"]),

    ("c", D, "    drop(open);\n    let beside", "    if true { return through(&std::fs::File::create(&target)?, &write); }\n    drop(open);\n    let beside", ["a_disk_taken_out_in_the_middle_of_a_save_has_the_old_text"]),
    ("c", "src/workers/delete.rs", "    in_the_trash(path).map_err(|why| match why {", "    in_the_trash(path).or(Ok(())).map_err(|why: trash::Error| match why {", ["on_a_disk_that_is_only_read_nothing_is_lost"]),
    ("c", FS, "            delete::any(from)\n", "            Ok(())\n", ["what_is_copied_arrives_on_every_kind_of_disk"]),
    ("c", D, "= std::fs::canonicalize(path)?;", "= path.metadata().map(|_| path.to_path_buf())?;", ["a_file_is_one_whatever_its_capitals_and_accents", "a_file_renamed_to_another_spelling_is_followed"]),
    ("c", FS, "        std::fs::copy(from, to)?;\n", "        if from.metadata()?.permissions().readonly() || std::os::macos::fs::MetadataExt::st_flags(&from.metadata()?) != 0 { return Err(std::io::Error::other(\"locked\")); }\n        std::fs::copy(from, to)?;\n", ["a_locked_file_is_copied"]),

    ("d", "src/app.rs", "            on_macos::take_files(app.workers.actions.clone());\n", "", ["Finder gives files to the application, closed and running"]),
    ("d", "src/app.rs", "    if is_lost {", "    if is_lost && false {", ["a window left off every screen comes into sight"]),
    ("d", "vendor/egui-winit/src/lib.rs", "self.control_click = self.modifiers.ctrl;", "self.control_click = false;", ["Ctrl+click opens the menu, on a row and in the text"]),
    ("d", MAC, "    if is_nobody() != Some(true) {", "    if is_nobody() != Some(false) {", ["what goes wrong with nobody reading is in log.txt"]),
    ("d", "src/workers/program/login.rs", "        if cfg!(test) || by_terminal {", "        if cfg!(test) || by_terminal || true {", ["started from Finder it has the PATH of the login shell"]),
    ("d", OSM, "    dispatch2::run_on_main(put_edit_menu);\n", "", ["the keys of a text field work in the dialog of the system"]),
    ("d", OSM, "    match said.status.success() {", "    match said.status.success() || true {", ["a file is opened with its application, and one that has none says so"]),
    ("d", MAC, 'ns_string!("ApplePressAndHoldEnabled")', 'ns_string!("Another")', ["text is typed and saved, and a key held down repeats"]),
    ("d", OS, '["-a".as_ref(), program.as_os_str(), path.as_os_str()]', '["-a".as_ref(), program.as_os_str(), "/".as_ref()]', ["a terminal is opened on a folder, and one that is not there says so"]),
    ("d", OS, '.chain(paths.iter().map(|path| path.as_os_str()))) {', '.chain(paths.iter().take(1).map(|path| path.as_os_str()))) {', ["Cmd+click takes one more row, and Reveal shows them all in Finder"]),
    ("d", "src/main.rs", "    let Ok(exe) = launch::program() else {\n        return;\n    };", "    let Ok(exe) = launch::program() else { return };\n    if exe.exists() { return }", ["a setting that needs another start keeps what was typed"]),
    ("d", "src/workers/delete.rs", "    trash.delete(path)", "    let _ = trash; any(path).map_err(|why| trash::Error::Unknown { description: why.to_string() })", ["a row deleted is in the Trash"]),
    ("d", "src/workers/program.rs", '    std::env::var_os("DEVELOPER_DIR").is_some()\n', '    true || std::env::var_os("DEVELOPER_DIR").is_some()\n', ["without Apple's tools nothing offers to install them"]),
    ("d", "assets/shortcuts/keymap-macos.json", '  { "keys": "alt+n", "command": "none" },\n', "", ["Option writes what each layout has there"]),
    ("d", "src/workers/disks.rs", "        Disks { mounts: mounts.collect() }", "        let _ = mounts.count(); Disks::default()", ["a folder of another machine is followed, saved in and has no Trash"]),
    ("d", OSM, "    board.clearContents();\n    match board.writeObjects", "    if !items.is_empty() { return Ok(()); }\n    board.clearContents();\n    match board.writeObjects", ["what is copied in Finder is pasted here, and the other way"]),
    ("d", "src/app.rs", "            ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::Minimized(false));\n", "", ["minimized and hidden, it comes back"]),
    ("d", "src/ui/mod.rs", "    paths.into_iter().map(Action::OpenPath).collect()", "    let _ = paths; Vec::new()", ["a file dropped from Finder is opened"]),
    ("d", "src/app.rs", "            ctx.send_viewport_cmd_to(viewport_of(state, id), egui::ViewportCommand::StartDrag);", "            let _ = id;", ["the window is resized by its edges, moved by its bar, and fills the screen and back"]),
    ("d", "src/state/files.rs", "            .filter(|doc| doc.text.len_bytes() > session::MAX_UNSAVED)\n            .map", "            .filter(|doc| doc.text.len_bytes() > usize::MAX - 1)\n            .map", ["the application is quit by its menu in the Dock, and asks when text would be lost"]),
    ("d", "src/workers/os/administrator.rs", "do shell script said with administrator privileges", "do shell script said", ["what only an administrator may write is written by one, or it is said"]),
    ("e", "vendor/winit/src/platform_impl/macos/app_state.rs", "if !is_session_ending() && ", "if ", ["the end of the session is not held up by a question"]),
    ("e", "vendor/egui-winit/src/lib.rs", "                if self.control_click { egui::PointerButton::Secondary } else { button }", "                if self.control_click && !pressed { egui::PointerButton::Secondary } else { button }", ["Ctrl+click opens the menu, on a row and in the text"]),
]
KEPT = pathlib.Path("target/breaks")


def of(name):
    return [one for one in BREAKS if one[0] == name and one[2] != one[3] and one[4]]


def apply(name):
    KEPT.mkdir(parents=True, exist_ok=True)
    for _, file, old, new, _tests in of(name):
        path = pathlib.Path(file)
        kept = KEPT / file.replace("/", "%")
        if not kept.exists():
            kept.write_bytes(path.read_bytes())
        text = path.read_text(encoding="utf8")
        assert old in text, (file, old)
        path.write_text(text.replace(old, new), encoding="utf8")


def restore():
    (KEPT / "said").unlink(missing_ok=True)
    for kept in KEPT.glob("*"):
        path = pathlib.Path(kept.name.replace("%", "/"))
        path.write_bytes(kept.read_bytes())
        kept.unlink()


def main():
    how, name = sys.argv[1:3]
    if how == "restore":
        return restore()
    if how != "desktop":
        apply(name)
    if how == "apply":
        return
    meant = [test for one in of(name) for test in one[4]]
    try:
        if how == "tests":
            # To a file: what a broken test leaves running would hold a pipe open.
            with open(KEPT / "said", "w+") as out:
                subprocess.run(["cargo", "test", "--no-fail-fast", "--", "--include-ignored", "--test-threads=1", *meant], stdin=subprocess.DEVNULL, stdout=out, stderr=out, timeout=600)
                out.seek(0)
                said = out.read()
            is_noticed = lambda test: re.search(rf"^test \S*{test} \.\.\. (.*\n)*?FAILED$", said, re.M) or f"::{test}' panicked" in said or re.search(rf"^    \S*{test}$", said, re.M)
        else:
            said = ""
            for check in meant:
                done = subprocess.run(["tools/desktop-mac/run.sh", *sys.argv[3:5], check], capture_output=True, text=True)
                said += done.stdout + done.stderr
            is_noticed = lambda test: f"FAILED {test}" in said
    finally:
        restore()
    if "error: could not compile" in said:
        print(said[-6000:])
        sys.exit("it does not compile")
    missed = [test for test in meant if not is_noticed(test)]
    for test in meant:
        print(("not noticed: " if test in missed else "noticed: ") + test)
    print("----")
    print("\n".join(line for line in said.splitlines() if re.search(r"panicked at|FAILED|^  *(left|right):|^test result|assert", line)))
    sys.exit(1 if missed else 0)


main()
