# Murci

A native, multiplatform code editor in pure Rust: an `eframe`/`egui` shell with
a command palette, tab bar, a sidebar holding a lazy file tree, and a custom
viewport-virtualized editor widget with Sublime-syntax highlighting and an LSP
client.

There is no design document. The rationale lives in comments at the code it
explains: read the file you are changing, and leave the reasoning there.

Rules are cited by subject ("the fourth rule: one file, one buffer"). The
ordinals are only the order they were written in, not precedence; code comments
cite them, so they stay, and nothing new gets one.

## The first hard rule: fast, lazy, never stale

- **Cost is proportional to what is on screen**, never to document length, file
  count, match count or tree depth. If a loop is bounded by the size of the
  user's project, it is the wrong loop.
- **Lazy by default**: list a directory on expand, parse on change, highlight
  visible lines. Never precompute on the chance it is wanted.
- **Lazy means deferred, not stale.** Derived data carries the version it came
  from (`Derived<T>`); a reply whose version no longer matches is dropped.
  Authoritative state — rope, cursor, tabs — is exact and synchronous.
  Correctness first, then find a cheaper way to be correct.
- **Never block the UI thread**: no filesystem, subprocess, lock or dialog. Hand
  it to a worker; take the reply as an `Action`.
- **Every job starts with `workers::start`**, which holds one the system has no
  thread for until it has: `std::thread::spawn` ends the editor there.
- **Coalesce, don't queue**: one in-flight job per subject; work arriving
  mid-flight marks dirty and redispatches once.
- **Invalidate narrowly**: the line, directory or document that changed.
- **Never walk or watch recursively.** Directories are listed one level at a
  time; watches are non-recursive and only for directories on screen
  (`FileTree::visible_dirs`), added on expand, dropped on collapse — and the
  folders above a root that is missing, until it is back, and those the project of an
  open file is looked for in, for the files that mark one (`Watches::projects`). **The user folder is
  the only exception**: every folder inside it is watched, one watch each
  (`AppState::sync_user_watches`), so people can sort what is in it.
- **On Windows nothing is watched**: a watch there keeps its folder open, and
  nobody could rename what is above it. The same folders and the open files are
  looked at every so often instead (`src/workers/check.rs`), with nothing left
  open in between. So is, on any system, a disk other machines write on
  (`disks::is_remote`), and everything once the system has no more watches. A Mac's watcher does not say
  what happened, so there it only says where to look. What is new in one way of following is tested in both
  (`Follow` in `src/state/tests.rs`).
- **A program that may write, move or delete the user's files runs with an
  `FsHandle::quiet` held**, and starts after its `wait`: a look at a folder
  keeps Windows from renaming what is above it, and what the program did is
  looked at when it ends.

What enforces it:

- **`AppState` is mutated only in `AppState::apply(Action)`**, driven by the
  drain loop at the top of the frame. No shared-mutex state, no UI-thread locks.
- **Workers never mutate**: owned snapshots in, `Action`s out over
  `crossbeam_channel`.
- **Panels and tab contents render through `&self`**, read `Ctx`, and return
  `Vec<Action>` — mutating mid-render is a compile error.

## The third hard rule: there is no single caret

- `view.cursor()` / `view.primary()` are only for what the view scrolls to
  follow and what the status bar reports. Anywhere else, it is the bug.
- Iterate `view.carets()`: sorted and disjoint, so those touching a range are a
  contiguous slice (`carets_touching`).
- An edit applies to every caret and the others survive, shifted — never
  dropped, merged away or left stale.
- New features are multi-caret from the first commit. A behaviour that cannot
  be per-caret says why in a comment at the site.

## The fourth hard rule: one file, one buffer

A file already open is the same buffer, never read again into a second rope.

- **A second view is a clone** (`Action::CloneTab`, peek popups): shared rope,
  own carets, scroll and selection.
- **Everything goes through `open_path`**, which brings forward a file open by
  that very name and asks the ipc worker about any other: what it really is, and
  whether another process has it. `path_found` takes the answer and looks the
  real name up **before anything is read**. No filesystem call on the UI thread,
  here or anywhere: a disk may never answer. Until it does the tab is in
  `opening`, and in the session.
- **A window is a shell.** `windows` holds tab bars, sidebars, status lines and
  folders; `docs` and `views` are one map each for the whole program. A second
  window is a viewport of this process, never a second process.
- **A window's tabs are one list, split or not** (`src/state/groups.rs`): each says
  which group it is in, and `Window::groups` is only where those go. `active_tab` is
  the tab worked in; what is on *screen* is `Window::fronts`, one a group, and a
  strip's own tabs are `Window::tabs_in`. A tab goes in with `Window::insert_tab`.
- **Across processes too**: `ipc::handoff` runs before any window and hands the
  launch to a running instance. When two processes do exist, `open_path` claims
  each path through the ipc worker; a path another process holds is handed to
  it. A claim ends when the last view closes, and on exit.
- **Never assume one view per document**: edits, reloads, renames and closes
  consider every view; the document goes when the last view does.

## The fifth hard rule: a file that moves is still that file

A rename, move, Save As, renamed parent folder or watcher-spotted move is a
*retarget*: the buffer stays, the path changes.

- **`AppState::retarget` is the one place**; new move sources resolve to
  `Action::PathMoved`. Rope, undo, carets, scroll and tabs are untouched.
- **Everything keyed by path moves with it**: documents at and under it, the
  LSP's open set, the ipc claim, `saving`, `user_marks`, `conflicts`,
  `close_after_save`, the reopen list, sidebar roots/expansion/selection, doc
  watches.
- **Retargeting onto an open path merges** (`absorb`): one rope, every view
  keeps its own carets. Unless another program did it and the file it landed on
  has unsaved text: that stays, as a buffer without a file (`part_unsaved`).
- **Never walk what moved**; what is open is already in `docs`.
- **Saving must never resurrect the old file.** When in doubt, retarget.

## The sixth hard rule: a file never lands on top of the user

Re-reading one of the editor's own files must never undo something the user
did, and reading a hand-edited file must never rewrite it.

- **Reload exactly the file that changed**: `user::user_file` identifies it,
  `reload_user_file` re-reads it. Never "reload everything".
- **State and file agree**: runtime preference changes are written back by
  `sync_settings`, once a frame, coalesced — not held until exit.
- **Our own write is not news**: it is marked in `user_marks` and its
  notification dropped.
- **A read is not a write**: after reading, the baseline (`settings_known`)
  moves to what was read, so the round trip stops.

## The seventh hard rule: the working tree is the user's

- **Never run** `git stash` (any form), `git checkout`/`git restore` over a
  modified file, `git reset --hard`, `git clean`, `git rebase`,
  `git commit --amend`, force push, or branch/tag deletion. If one seems
  needed, ask the user to run it and say why.
- **Stage by name every path this work touched, and nothing else.** Never
  `git add -A`; the user usually has edits in progress (`md/todo.md`).
- **`.syntaxes/` is the exception: when it has changed, commit it**, whoever
  refreshed it, by path and in a commit of its own. Read the diff first, and
  run `make syntax-tests` and `make conformance`: a count that moved goes in
  `EXPECTED` with it.
- Reading — `git show`, `git diff`, `git log` — is always fine.

## The eighth hard rule: a preference is the editor's, a view's is the view's

A **preference** is about the editor (sidebar side, font, pointer, syntax
scheme) and lives in `settings.json`, `editor.json`, `theme.json`,
`colors.json`. What a **view** draws (word wrap, minimap, current-line band,
gutter, whitespace, folding, …) belongs to that view and is never written there.

- **`AppState::settings()`** is the only way to read a preference
  (`metrics()` and `theme()` likewise). Changing one in any window
  changes it everywhere.
- **A syntax may answer some of them for its own files**: `by_syntax` in
  `editor.json`, by the settings' own names, merged one answer at a time over
  what is built in. `SAID_BY_SYNTAX` lists which, and each of those is read
  with the document in hand: `AppState::settings_for(syntax)` or
  `settings_in(view)`, never `settings()`. A project's `.editorconfig` comes
  over it, and what a view or a file was told by hand over both.
- **A window has one answer of its own: its sidebar's**, shown or not and how
  wide (`Window::sidebar`, kept in `session.json`). `None` follows the
  settings, which toggling and dragging never write. Read with
  `AppState::sidebar_visible()` and `sidebar_width()`.
- **A view's answers are `EditorView::prefs`** (`ViewPrefs`, all `Option`s).
  `None` means "follow the settings". Read with
  `view.prefs.word_wrap(state.settings_in(view))`, never `settings().word_wrap` when a
  view is in hand.
- **Toggles go through `AppState::toggle_pref`**: flip the resolved answer,
  store it only if it differs from the settings (`session::opinion`). Nothing
  goes to `settings.json`.
- **A view's answers travel with the file**, in `session.json` and
  `places.bin`; only what was actually said is written.
- **`apply_settings` touches no view.**
- **A pinned view sets its own answer** where it is built (a hover:
  `prefs.word_wrap = Some(true)`).
- **Zoom and font are per process** (egui has one zoom and one atlas).

## The other window rule: every window closes on its own

- Closing a window closes that one; closing the last is quitting. Quit closes
  all. No window is another's parent; `open_window` copies only the folders.
- **Closing the last tab closes the last window** and leaves the tab open, so
  the session brings it back; dirty text is carried in the session.
- **`close_window` decides.** A dirty buffer with no other view moves to the
  most recently used surviving window (`focus_order`), with carets, scroll and
  undo. The unsaved-work question is asked only when the last window closes.
- **The root viewport is the platform's asymmetry**: egui's root cannot be
  hidden and closing it ends the process, so `AppState::root` says which window
  it draws, and closing that window hands the root to a survivor.

## The ninth hard rule: the screen is the user's

Never take a screenshot, synthesise input (`xdotool`, `ydotool`, `wtype`,
`uinput`, …), activate windows or capture the screen. Verify with `make check`,
the tests and reading the code; reason about layout at the widget, in a
comment. Report what you could not check ("built, installed, not looked at").
`make run` is fine when the user asks for it.
`make desktop-windows` and `make desktop-mac` move a mouse and type, on another machine and never here.
`make desktop-linux` runs here, on a screen nobody sees: its keys and clicks go to that screen's own compositor and to nothing else, it takes no picture, and must stay so.

## The tenth hard rule: Enter never destroys anything

- **`Dialog::default` is the safe answer**: Cancel in a confirm, or the option
  that loses nothing (Keep Both, Keep Mine).
- **The focused button is lit and ringed** from the frame the dialog appears.
- **Enter is left to the focused button** (egui makes it a click), never mapped
  to an index. Escape is consumed by the dialog.
- **Ask with `AppState::ask`**: buttons in drawn order, affirmative first,
  `default` on the safe one. Never a native message box.

## The eleventh hard rule: the user folder is the user's

Never write, create or delete anything in `<install>/user/`. Change `assets/`
(the built-in file), then say in one line what changed, for a user file that
overrides it.
Reading is fine.

## The twelfth hard rule: there is one version, and it is this one

No backward compatibility: no released versions, no other readers.

- One field per fact; no fallback arms, no `version` field, no migrations.
- Change formats in place; a file on disk just loses that part.
- Say what a change costs in one line ("sessions written before this come back
  without their sidebar").
- Every file is `#[serde(default)]` — for hand-edited files, not old builds.

## The thirteenth hard rule: the tree is committed as it stands

- **One commit, holding whatever this work touched** — unrelated fixes
  included; say what is in it.
- **Never reshape the tree for the log**: no `git add -p`, no reverting to
  commit around a change, no splitting a change's paths across commits.
- **Correcting yourself is a new commit.**

## The fourteenth hard rule: every answer is on the settings page

Every file of answers — `settings.json`, `editor.json`, `theme.json`,
`colors.json`, `colors-light.json`, `lsp.json`, `language-tool.json`, `git.json`, `find.json`,
`format.json`, `external.json`, and a color scheme's `globals` — is rows in the settings window, built from each file's `DOCS`
table and the value's type.

- **No list of settings in `src/ui/settings.rs`** — only what a type cannot
  say: fixed string sets, numeric limits (`range`, matching what `clamped()`
  enforces), shapes with no row.
- **Omissions are named**: `Kind::Skip`, listed in
  `every_setting_is_on_the_page_or_named_as_not`.
- **Keymaps, mousemaps and `menus/` are not answers** and are left out;
  `every_file_of_answers_is_on_the_page` forces every new file to be
  classified.
- **The page writes through `set_setting`**: applied at once, marked in
  `user_marks`, written back when the drag stops.

## The other hard rule: everything is a command

Anything invocable — menu, button, right-click, key, wheel — is a `Command`
first. Adding behaviour means:

- a `Command` variant, a `parse` arm and a `to_action_for` arm in
  `src/keymap/command.rs` (bindable in `keymap.json` and `mousemap.json`);
- a row in `Command::catalogue()` if someone would look for it by name (it is
  the menu bar — there is no other);
- a default chord in `assets/shortcuts/keymap.json` (and in
  `keymap-macos.json` where a Mac's habit differs), or in the map of the
  surface it is about (`keymap::Layer`: the tree, the palette, the find row's
  fields), dispatched over it while that surface has the keyboard. A widget
  reads a key itself only when what it moves is egui's state rather than ours:
  the dialog's focus (the tenth rule), the settings page's search box;
- a line in `assets/menus/*.json` if it deserves a menu entry.

Menus carry captions only, never chords. A caption of exactly `{action}` asks
`Command::caption_for`. What is on or off is a checkbox with one caption
(`Command::checked`), never words that change. Never call an `Action` constructor from a menu when a
command resolves to it. Commands on something pointed at read `Target` and fall
back to what is active.
**A row that can do nothing says so**: `AppState::offers` greys what has nothing to
do now and leaves out what never will. It is asked each frame, so it reads only
what is in hand; what the disk knows is asked once when the menu opens
(`src/state/menu.rs`), and is every row's answer.

## The progress rule: whatever takes time is in the indicator

The status line has one indicator, there whether or not anything runs unless
the user took it off the line (`status_progress`), and behind it the one list of
what the editor is doing and what it last did. **Anything that can outlive
`progress::DELAY` is on it, no matter what does it or who asked**: a worker, a
subprocess, a language server, a walk, a disk that does not answer.

- **Describe it as `progress::Work` and hold the `Reporter`** for as long as the
  work lasts; dropping it closes the row as done, so what failed or was given
  up says so with `finish`. Hold it where the work's own state
  is, never beside it, so neither can outlive the other.
- **`stopped_by`/`stopped_at` wherever it can really be stopped**, and never
  where the button would do nothing. Stopping leaves nothing half made.
- **`passing`** for what the editor does by itself: `background_tasks` says
  whether it is listed.
- **What tells the user it went wrong does it with `Reporter::fail`**, so its
  row and the message agree.
- **The indicator is only colored**, and never moves: no count, no bar. A job is one row of its list.
- **`once_slow`** for what is done many times a second, provided it advances.
- **Waiting for a person is not work**: a dialog, or a program handed to them.
- **No spinner, turning icon, other indicator, "…ing" label or cancel button on the status line.**

## The CI rule: a test that failed there is reviewed, not run again

Every test that fails on CI is read carefully, to see whether it can be written
in a more predictable and consistent way. That it passes the next time answers
nothing.

- **Find out why it failed first**: its log, and the picture and the sample a
  desktop check leaves. It may be the editor that is wrong, and then that is
  what is fixed, with a test of its own.
- **Wait for what is meant to happen, never for a time**: a slow machine takes
  longer than any pause. Where only a pause will do, a comment says why.
- **Nothing depends on how fast the machine is**, on what another test left, or
  on the order they run in.
- **Look for the same weakness in the tests beside it**, and put it right there too.
- **Never made to pass** by trying again, a longer wait, a looser assertion or
  leaving it out. If the cause is not found, say so.
- **Run it several times where it failed** before calling it consistent.

## Out of scope: a debugger

Murci is an editor and will not have a debugger, nor anything that only means
something with one: breakpoints, debug lenses, inline values, the debug adapter
protocol. Do not suggest or start one.

## The version rule: only the last number moves

A release is the one before it with the last number one higher: `1.0.0`, `1.0.1`,
… `1.0.9`, `1.0.10`, … `1.0.100`. **Never raise the first two, never go back to
zero and never skip one**, whatever the release holds: the last number is the
count of releases made. A tag is never moved or used again; what is wrong in a
release is put right in the next. **`make release` is releasing**, and nothing else
is: `release.yml` counts one more, tags it once everything passes, and the tag
publishes. Nobody writes a version by hand, and **nobody runs `make release` or
pushes master but when the user asks for it**. A push is tested, and given to
nobody. How one is made is in `distribution/README.md`.

## The licence rule: a dependency that is not permissive cannot come in

Murci is GPL-3.0-or-later **and** sold commercially (`LICENSE.md`); both depend
on every dependency permitting proprietary redistribution and on one copyright
holder.

- **Allowed**: MIT, Apache-2.0, BSD, ISC, Zlib, Unicode-3.0, CC0, 0BSD,
  Unlicense, BSL-1.0, or a choice including one. **Never**: GPL, LGPL, AGPL,
  MPL, SSPL, source-available, or unlicensed.
- **GPL 3, forced**: Apache-2.0-only crates (including `vendor/winit`) rule out
  GPLv2.
- **A new dependency is a row in `THIRD-PARTY.md`** (from `cargo metadata`), and
  its text is gathered by `make licences`;
  the commit says what came in under what.
- Contributions need the right to relicense.

## Workflow (every change)

1. **`make install` after each change** — the user runs the installed binary
   (`local.mk` names `$INSTALL_DIR`). `cargo` may not be on `PATH`:
   `PATH="$HOME/.cargo/bin:$PATH" make install`.
2. **Commit after each change**: one commit, per the thirteenth rule.
3. **`make check` is the gate**: clippy over every target (no new warnings),
   `make test`, and the syntax tests when relevant. **No test may touch the
   clipboard** outside `make clipboard`, **nor ask the user for anything** (a password)
   outside `make administrator`, **nor open a window** outside `make dialogs`; such tests are `#[ignore]`d.
4. **A patched dependency stays patched.** `vendor/egui-winit` (Ctrl+V with
   files on the clipboard, Super, a Mac's Control-click, saying a copy failed, which window of the system a viewport is, where a key was struck), `vendor/winit` (Wayland `wl_data_device` both
   ways, `xdg-session-management-v1`, the activation token, the files Finder opens the program with, what a Mac's list of emoji inserts, a tab dragged under a Mac's title bar) and
   `vendor/ferroni` (our open PR to it, byte for byte)
   are upstream plus changes marked
   `MURCI PATCH`; `vendor/syntect` is upstream master plus merged PRs plus ours
   (`vendor/syntect/FORK.md`). Losing any of them is silent. When upgrading:
   - re-vendor and re-apply by hand per `vendor/PATCH.md`;
   - match the version `eframe` resolves (`cargo tree -i winit`, `-i
     egui-winit`) or the patch does nothing;
   - `the_vendored_backend_is_still_patched`,
     `the_vendored_windowing_is_still_patched` and
     `the_vendored_ferroni_is_still_patched` guard the markers — never delete
     one to pass;
   - run `make clipboard`, and state the versions moved from and to.
5. **Changing `vendor/syntect`**: commit it on `next` in the clone first and
   copy it here (`make syntect-drift REF=next` proves the copy); upstreaming
   follows `FORK.md`. Then `make bench` (state per-line cost before/after in the
   commit) and `make conformance`, whose per-folder counts are asserted exactly
   by `EXPECTED` in `src/syntax/sublime.rs` in both directions. Never edit a row
   to pass — put the new number in and say what moved it.

## Layout

```
README.md, COPYING, LICENSE.md, THIRD-PARTY.md   what it is, the MURCI_* table, licences
Makefile        every command; `make help` reads it
tools/          budget.sh (timeouts for long targets), desktop-windows/ (`make desktop-windows`: a real Windows desktop, over SSH), desktop-mac/ (`make desktop-mac`: the same on a Mac, only on GitHub's), desktop-linux/ (`make desktop-linux`: the windows, on a hidden screen), film/ (the project seen in what `make film` draws for the website), release-notes.sh, sublime-oracle/, syntect-drift.sh
build.rs        compiles Sublime's syntaxes in from .syntaxes/, rewrites patterns a backtracking engine
                cannot answer in time (src/syntax/untangle.rs, shared via #[path]),
                compiles the set in
src/
  disk.rs       the one name a file has (`real`), and replacing its contents
  main.rs       bootstrap
  launch.rs     what a launch asks for: the command line, a pipe, the folder it was made in
  listing.rs    the languages and servers listed in the README and on the website, written from our tables
  hygiene.rs    repository self-checks: no machine-specific paths, every make
                target on `make help`, every MURCI_* in the README
  testing.rs    the one folder the tests may write in
  app.rs        drains the action channel, renders the shell
  state/        AppState (`mod.rs`: the struct, `apply` with one line an action, and the
                free functions edits are built from; what each action does by feature in
                `files`, `windows`, `sidebar`, `carets`, `editing`, `language`, …), Action, Document, History, tabs,
                Derived<T>, file tree, shelf, find results
  keymap/       keymap/mousemap parsing, chord dispatch, Command
  git/          what git can be asked per repository
  user/         the user folder: settings, keymaps, menus, session
  ui/           palette, tab bar, sidebar, status bar, dialogs, popups, settings page
  panels/       the file tree (`Panel` is a trait for `&self`)
  tabs/         TabContent + registry: editor, picture
  workers/      fs (and `check`, its watcher on Windows), highlight, LSP, git, ipc, find, format, glyphs, …
  syntax/       language registry, sublime set, scope colours, conformance
assets/         templates, laid out exactly like the user folder
  settings/ theme/ shortcuts/ menus/ session/ syntaxes/ color-schemes/ fonts/
  fonts/*.ttf   icon and emoji fonts, compiled in (`make icons`, `make emoji`)
  desktop/      Linux desktop entry and icon, the icon and manifest of murci.exe and those of Murci.app
distribution/   a folder for each way of publishing (`pacman/`, `rpm/`, `apt/`, `homebrew/`, `winget/`, `chocolatey/`, `npm/`, `store/`), the key and the script that sign them, and README.md, which says how each is done
.syntaxes/      the build's input, committed so a clone builds offline; `make
                syntaxes` refreshes it and the result is a diff to read
website/        https://murci.quack.uy: `public/` is the whole site but for the Worker that serves its film in parts, and `npm run deploy` there publishes it with wrangler
vendor/         egui-winit, ferroni, winit, syntect (see workflow 4); PATCH.md
```

## The user folder

Portable: everything lives in `<install>/user/` (`$MURCI_USER_DIR` overrides;
the platform config dir only if the install folder is read-only), laid out as
`assets/` is. The built-in files are compiled in and never copied out
(`user::BUILT_IN`): a user file holds only what differs and is read over them
(`user::overrides` writes it), except a menu, which replaces its built-in one.
"Default …" in the palette shows the built-in file; nothing is migrated.

**People sort what is in it into folders of their own**, and everything but
`session/` is found there (`user::path_for`, `user::sorted_in`): one of our files
by its name anywhere in the folder it belongs to, its usual place first; a
scheme or a font by its file name, or by its path (`light/solarized`) where two
share it. Both read the disk, so never on the UI thread; `user::user_file` does not.

- `settings/`: `settings.json` (the application: zoom, sidebar side, pointer,
  window) and `editor.json` (the code: font, font size, wrap, minimap, caret,
  color scheme) — one struct, two files, each followed by the one of this system
  (`settings-linux.json`, `editor-macos.json`, …), where what it names is written back; plus `lsp.json`, `language-tool.json`
  with `language-tool-ignore.json` (the words it accepts), `git.json` (argv per Git-menu operation), `find.json` (what find-in-files
  skips and shows), `format.json` (formatters, then the language server), `external.json` (where every server and tool is downloaded from).
- `theme/`: `theme.json` (every gap and size), `colors.json` (every
  interface colour) and `colors-light.json` (the same for the light look).
  Which look is worn is `appearance`; each has a color scheme of its own, and
  only `AppState::sync_appearance` changes the one in force (`Theme::shade`).
- `color-schemes/`: `.tmTheme` and `.sublime-color-scheme` schemes, chosen by
  `color_scheme` in `editor.json`; many compiled in from the set `bat` curates.
  `<scheme>.sublime-color-scheme` beside a scheme of that name customizes it,
  as in Sublime.
- `shortcuts/`: `keymap.json`, `mousemap.json`, and one map per surface that
  takes the keyboard (`-tree`, `-palette`, `-field`), used only while it has it.
  Each is followed by its platform overlay (`keymap-macos.json`, `-linux`,
  `-windows`) holding only what differs there. Chords say `primary` for ⌘ on a
  Mac and Ctrl elsewhere; `ctrl` is the Control key and `cmd` is ⌘ (Super elsewhere).
- `menus/`: the context menus, one file per surface.
- `session/`: `session.json` (what was open), `places.bin` (recent positions),
  `undo.bin` (undo stacks, read on first Ctrl+Z), `highlights.bin` (the colours
  on screen, so a start draws them), `folders.json` (the folders
  on offer), `language-tool.json` (files the prose checker skips).
- `syntaxes/`, `fonts/`: user drop-ins, listed with a `user: ` prefix.
- `murci.log`: what the editor said and what went wrong, of this run alone
  (`src/logfile.rs`): starting empties it, and grown long it keeps its latest lines. A run begins
  and ends with a line, so one without its end died. It has what the Log tab shows but for
  what the editor did by itself in no time (**nothing that a write to it causes may be written in it**), every
  task that was slow or failed though nobody is told, what the libraries warn of, panics, slow frames, and the last
  words of a server that died. **What goes wrong is never only printed or dropped**: `complain!` where
  `eprintln!` would be, `logfile::note` for what nobody has to hear of. Never the text of a file, though the last words of a server may quote one.

All files are JSON with comments, read by `user::jsonc`. Every file of answers
is written by `user::documented` from its `DOCS` table; a test fails if an entry is undescribed or the template drifted
(`MURCI_REGEN=1 cargo test` regenerates).

**Theme ≠ color scheme**, divided where Sublime divides them. `colors.json` is
the window around the page: sidebar, tab strip, menus, status line, fields. The
color scheme (`user/color_scheme.rs`) is the page: its `rules` say what a scope
stack is drawn like (`Style`), its `globals` say what the editing area is drawn
in (`Globals`: background, caret, selection, gutter, guides, brackets), under
Sublime's names and with Sublime's answers for what a scheme leaves out. Those
answers, and every colour function, are measured from Sublime
(`murci_scheme_oracle.py`, `probes/scheme-answers.json`) and asserted by
`the_probe_schemes_resolve_as_sublime_resolves_them`; re-measure with
`make oracle` before changing one.

## Adding things

- **A command, shortcut or menu entry**: see "everything is a command".
- **Something beside a tab** (search, job, question): a shelf
  (`src/state/shelf.rs`) whose result is a *tab* (e.g. `src/state/linked.rs`),
  never a sidebar panel. The sidebar is only the file tree.
- **A tab type**: implement `TabContent` in `src/tabs/`, register in
  `src/tabs/mod.rs`.
- **Syntax colours**: nothing — drop a `.tmTheme` or `.sublime-color-scheme`.
  UI drawn in a code colour names a scope in `user::color_scheme::NAMED`; a
  new thing drawn in the editing area takes a Sublime global, never a
  `colors.json` entry.
- **A syntax that neither Sublime nor `bat` has**: a row in
  `src/syntax/sources.json` with its repository, files and licence, which must be
  permissive, then `MURCI_SYNTAXES_FETCH=sources cargo build`. Only what is already
  in Sublime's format, and only once tried on real files. What is wrong in it is a row
  in `src/syntax/untangle.rs`.
- **A language**: usually nothing; definitions are found by extension or first
  line, and comment/indent rules come from `.tmPreferences`
  (`Syntaxes::rules_for`). A row in `src/syntax/language.rs` is
  for what has a server or is matched on by name; a syntax without one is
  `Language::Other`, and takes a server named for it all the same. Which of the
  two a file is, `Document::spoken` says. Users drop `.sublime-syntax` into `user/syntaxes/`.
- **What a language's project is**: a server is rooted at the project its file
  is in, never at the sidebar's folder, which may hold several. A language's
  marks are its row in `tiers` in `src/workers/project.rs`.
- **An LSP server**: a row in `candidates` in `src/workers/lsp/known.rs`, best first,
  written from what the server says of itself, installing into `servers/` beside the binary (`$MURCI_SERVERS_DIR`), never
  globally or as root, and a Python one in an environment of its own. One never run
  by us says "Not tried". One that is only ever for who names it (a speller) is in
  `ON_REQUEST`. `use` in `lsp.json` says which a language has, which "Choose Language
  Servers" and the settings page write (`lsp::picked`), and `servers` there where one
  is that we do not know.
- **A linter, or what else stands beside a language's server**: a row in `BESIDE`
  there, with the files that say a project uses it. A file has several servers
  (`Document::servers`), each a `Key`, and whatever is kept of one is kept by it.
  A question goes to the first that says it answers (`put_to`), or to all where
  the answers can be put together (`ASKED_OF_ALL`).
- **Anything downloaded while Murci runs**: its address or package is an entry of
  `src/user/external.rs`, never a literal where it is used, so that a user can
  put it right when it moves. An install names it in braces: `{clangd}`.
- **LanguageTool** (`src/workers/languagetool/`) installs the same way, with a Java
  of its own: downloaded by the user from who makes them, never shipped by us.
  It starts at the first text to check and stays until Murci ends.
- **A preference**: a field on `Settings` and a line in `APP_DOCS` or
  `EDITOR_DOCS`, and in `SAID_BY_SYNTAX` if it is read with a document in hand,
  then `MURCI_REGEN=1 cargo test`. Likewise the `DOCS` of the
  other files; gaps go on `Metrics`/`theme::DOCS`, colours on `Colors`. Never a
  literal padding, size or colour in a widget (a shade of a theme colour is
  fine).
- **A `make` target**: a `##` comment on its line (`make help`); long ones run
  under `$(BUDGET)`; one that never returns declines without a terminal.
- **An environment variable**: a row in the README's `MURCI_*` table, with its
  default.
- **A list to pick from**: a `palette::Kind`, never a second palette-like
  widget.
- **A question**: a `Dialog` via `AppState::ask` (the tenth rule). Never about
  an empty buffer.
- **A popup**: `AppState::open_popup` with a `TabContent`; `Chrome` says what it
  draws, `transient` marks pointer-opened ones that never take the keyboard.

## Commands

`make help` is the only list. Beyond it:

- **Nothing hangs**: long targets run under `tools/budget.sh`. A budget firing
  is a hang until proven otherwise — find the cause before raising it.
- **`make run` declines without a terminal**; never use `FORCE=1` to get round
  it.
- **Never reach into `target/release/deps/`**: the editor binary sits beside the
  test harnesses with only a hash between them, and picking wrong looks exactly
  like a hang. Go through `cargo test`/`make corpus`, and build before
  measuring.

## Syntax tests and the corpus

- **Every test that loads the compiled syntax set is `#[ignore]`d**, with the
  reason in the attribute. `make syntax-tests` runs them (minus those with
  their own targets: `conformance`, `clipboard` and every `bench*`).
  `make check` runs them when `git status` shows changes under the Makefile's
  `SYNTAX_SOURCES`. Tests that build a tiny set from inline YAML are not
  ignored.
- **The corpus has a budget** (`CORPUS_BUDGET`). When it fires, it is a parser
  pathology: kill it, narrow (`make corpus LANG=X`,
  `MURCI_CONFORMANCE=<file>`), fix, then rerun. Never raise the budget to pass.
  Re-time before believing any note that a file is slow.

## Finding out what is colouring something wrong

**Ask Sublime Text first**: `make oracle` probes the installed copy;
`tools/sublime-oracle/` has the method and what is settled.
`tools/hidden-sublime.py` asks a copy on a hidden screen, definitions Sublime
refuses included: no dialog reaches the user. Ask in **both versions**, and
where another syntax is entered in each mix of the two; give every case scopes
of its own, since all of them are loaded at once. Where Sublime refuses a
definition or loses colour, colour what there is and warn. Then:

1. Narrow: `make corpus LANG=Java` prints every failure;
   `MURCI_CONFORMANCE=<file>` keeps all of one file's.
2. Read `target/*/build/murci/*/out/sublimehq.report`: skipped definitions and
   unresolved references. There are none; one is a problem, and the build warns.
3. Dump scope stacks per operation in a temporary `#[cfg(test)]` module, with
   each level's `meta_scope`/`meta_content_scope`/`clear_scopes`.
4. Check which definition answered (`Syntaxes::tier_of`/`index_of`).
5. Bisect the pipeline: definitions only move with `make syntaxes`; read the
   staged files under `target/*/build/murci/*/out/packages/`. `touch build.rs`
   after changing `vendor/syntect` before measuring how the set is built.
6. Count with temporary atomics when the question is "how often".

**Measure before explaining** — explanations here have been wrong every time
they replaced a measurement. Corpus `@` assertions concern Sublime's symbol
index, which this editor lacks: printed, never counted as passing.

## `md/` is scaffolding

Gitignored working notes on what is still open, meant to shrink and be deleted.
What is open on the Mac is in `md/things.md`.
Anything others need moves to `vendor/syntect/FORK.md`, here, or a code
comment.
