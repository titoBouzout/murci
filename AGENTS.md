# Murci

A native, multiplatform code editor in pure Rust: `eframe`/`egui` shell with a command palette, tab bar, a flippable sidebar holding a lazy file tree,
and a custom viewport-virtualized editor widget with Sublime-syntax highlighting
and an LSP client.

There is no design document: the rationale lives in the comments at the code it
explains, where it cannot drift out of step with it. Read the file you are
changing, and leave the reasoning there.

**About the numbers on the rules below:** they are the order the rules were
written in and nothing else — not importance, not precedence. There is no
second, the count has gaps, and two of them have no number at all. So **cite a
rule by its subject, not by its number** ("the fourth rule: one file, one
buffer"), which is what every heading already carries and the only half of the
name that means anything. Nothing new gets a number.

## The first hard rule: fast, lazy, never stale

Everything is written with performance in mind. Do the least work that can
produce the answer, do it as late as possible — and never let "as late as
possible" become "wrong for a frame".

- **Cost is proportional to what is on screen, never to what exists.** Not
  document length, not file count, not match count, not tree depth. Before
  writing a loop, ask what bounds it; if the answer is "the size of the user's
  project", it is the wrong loop.
- **Be lazy by default.** List a directory when it is expanded, parse when the
  text changes, highlight the visible lines. Never precompute a thing on the
  chance it will be wanted.
- **But never out of sync.** Lazy means *deferred*, not *stale*. Anything
  derived carries the version it was computed from (`Derived<T>`), and a reply
  whose version no longer matches is dropped, not shown. Authoritative
  state — rope, cursor, tabs — is exact and synchronous, always. If a shortcut
  would leave the screen disagreeing with the state, it is not a shortcut worth
  taking; correctness wins, then find a cheaper way to be correct.
- **Never block the UI thread.** No filesystem, no subprocess, no lock, no
  dialog. Hand it to a worker and take the reply as an `Action`.
- **Coalesce, don't queue.** One in-flight job per subject; work that arrives
  mid-flight marks dirty and redispatches once, so a slow job cannot build a
  backlog.
- **Invalidate narrowly.** Recompute the line, the directory, the document that
  actually changed — never "refresh everything" because it is easier to write.
- **Never walk or watch recursively.** Directories are listed one level at a
  time, on expand; file watches are non-recursive and exist only for the
  directories on screen (`FileTree::visible_dirs`), installed on expand and
  dropped on collapse. `RecursiveMode::Recursive` must not reappear.

What makes it hold, structurally — break one of these and the rest stop being
enforceable:

- **`AppState` is mutated in exactly one place:** `AppState::apply(Action)`,
  driven by the drain loop at the top of the frame. No `Arc<Mutex<AppState>>`,
  no locking on the UI thread.
- **Workers never mutate.** They take owned snapshots and reply with `Action`s
  over a `crossbeam-channel`.
- **Panels and tab contents render through `&self`.** They read `Ctx` and
  return `Vec<Action>` — which makes "a panel cannot mutate state mid render" a
  compile error rather than a convention.

This rule outranks convenience. A simpler implementation that scans the whole
document, walks the whole tree, or paints every row is not acceptable, and
neither is a fast one that shows the user something that is no longer true.

## The third hard rule: there is no single caret

A view holds *carets*, plural, always. One caret is just the common case, never
the assumed one. Anything that reads, moves, decorates or edits at "the cursor"
must do it for every caret, and anything painted for the caret's line must be
painted for every caret's line.

- **`view.cursor()` / `view.primary()` are for exactly two things:** what the
  view scrolls to follow, and what the status bar reports. Reaching for either
  anywhere else — a highlight, an edit, a motion, a lookup — is the bug.
- **Iterate `view.carets()`.** They are kept sorted and disjoint, so the ones
  that touch a range are a contiguous slice found by binary search
  (`carets_touching`): per-caret work stays proportional to what is on screen,
  not to how many carets exist.
- **Edits apply to all of them, and the other carets survive.** An edit at one
  caret shifts the ones after it; none of them may be silently dropped, merged
  away, or left pointing at stale offsets.
- **New features are multi-caret from the first commit,** not retrofitted after
  someone notices the feature quietly works on one caret only. When a
  behaviour genuinely cannot be per-caret, say so in a comment at the site with
  the reason — it is an exception that has to be argued, not a default.

## The fourth hard rule: one file, one buffer

The editor never opens a duplicate of a path. A file already open is *the same
buffer*, reused — never read a second time into a second rope. There are no
versions of a file, so there is nothing to reconcile and no save that can throw
another view's work away.

- **A second view is a clone, not a second open.** `clone_tab` and peek popups
  give a view that shares the rope and keeps its own carets, scroll and
  selection. Opening a file that is already open goes to the tab that has it.
- **Everything funnels through `open_path`.** It canonicalises first — a
  symlink, a relative path and an absolute one are one file — and looks the
  document up by path before reading anything. A new entry point that reads a
  file itself is the bug.
  **Its `canonicalize` and `is_dir` are the one filesystem call the first rule
  allows on the UI thread**, and they are there because this rule needs the
  answer *before* deciding anything: handing the question to a worker means
  the decision about whether this file is already open happens a frame later,
  by which time a second open of it can have started. It is two `stat`s on a
  path somebody just pointed at, it is not a walk, and it is not licence for
  the next one — everything else that touches a disk goes to a worker.
- **A window is a shell, not a place documents live.** `windows` holds tab
  bars, sidebars, status lines and the folders that window is working in;
  `docs` and `views` are one map each for the whole program. So a file open in
  two windows is one rope with two sets of carets, and a second window is a
  viewport of this process — never a second process, which could not share a
  rope. Anything a window owns goes in `Window`; anything a document owns must
  not.
- **This holds between processes too.** Starting the editor again is not a
  second editor: `ipc::handoff` runs before a window exists and hands the
  launch — folder, files, or nothing — to the process already running, which
  opens it and raises itself. Two processes exist only when none answers (no
  runtime directory, no unix sockets, two cold launches racing), and then
  `open_path` claims each path through the ipc worker before reading: a path
  another *process* holds is handed to it to show and raise, not opened here. A
  file stops being ours when its last view closes, and on exit.
- **Never assume one view per document.** An edit, a reload, a rename or a
  close must consider every view of that document — `self.views.values()` — and
  the document only goes away when the last of them does.

## The fifth hard rule: a file that moves is still that file

The editor never leaves a buffer pointing at a name that has moved. A rename, a
move, a Save As, a folder renamed above a dozen open tabs, or a move the watcher
spots — all of them are a *retarget*: the buffer stays, the path changes.

- **`AppState::retarget` is the one place it happens.** The rope, the undo
  history, the carets, the scroll and the tabs are untouched; `Document::path`
  and the language derived from it are new. A new way to move a file resolves to
  `Action::PathMoved`; it does not do the bookkeeping itself.
- **Everything filed under a path moves with it:** the documents at it and under
  it, the language server's idea of what is open, the ipc claim, `saving`,
  `user_marks`, `conflicts`, `close_after_save`, the reopen list, the sidebar's
  roots, expanded folders and selection, and the doc watches.
- **A retarget onto a path that is already open merges them** (`absorb`): two
  documents that turn out to be one file become one rope, and every view keeps
  its own carets and scroll. Never two ids for one file — that is the fourth
  rule, and moving is the thing most likely to break it.
- **Never walk what moved.** It is bounded by what is open, which is already in
  `docs`. A renamed directory is never listed to find out what was under it.
- **Saving must never resurrect the old file.** A tab left on a stale path
  writes the file back into existence beside the one that was renamed, splits
  the user's work across two files, and is the exact failure this rule exists to
  make impossible. When in doubt, retarget.

## The sixth hard rule: a file never lands on top of the user

The editor keeps its own files — `settings.json`, `theme.json`, the maps, the
menus, `language-tool.json` — and it *writes* some of them. Re-reading one of
them must never undo something the user did. Nothing the user changed at
runtime may be reverted by the editor reading a file back, and no file the
user wrote by hand may be rewritten because the editor read it.

- **Reload exactly the file that changed.** A watcher event or a save names a
  path; `user::user_file` says which of our files it is, and
  `reload_user_file` re-reads that one. "Reload everything, it is cheap" is
  the bug: ignoring a word rewrites `language-tool.json`, and re-reading
  `settings.json` because of it reset the user's zoom.
- **State and file agree, always.** A preference changed by a chord or a menu
  is written back (`sync_settings`, once a frame, coalesced) rather than held
  in memory until exit. If they may disagree, then *any* read is a chance to
  lose what the user did — and the read will happen, from a watcher, a save,
  or another window.
- **Our own write is not news.** Anything the editor writes is marked in
  `user_marks`, and the notification it causes is dropped: re-reading it
  throws away everything derived from it — colours, prose corrections — to
  arrive back where we already were, and the user sees the screen flash.
- **A read is not a write.** After reading a file, the baseline moves to what
  was read (`settings_known`), so the round trip stops there. Otherwise the
  editor would rewrite a hand-edited file in its own format, comments and
  order and all, a moment after the user saved it.

## The seventh hard rule: the working tree is the user's

Uncommitted work in this repository belongs to the user and must survive every
change made here, untouched. Git commands that can discard, hide or rewrite it
are never run — not to "clean up first", not to get a build to pass, not
because a task would be easier from a clean tree.

- **Never run:** `git stash` (or `pop`/`drop`/`clear`), `git checkout` or
  `git restore` over a modified file, `git reset --hard`, `git clean`,
  `git rebase`, `git commit --amend`, force push, branch or tag deletion.
- **Name the paths the work touched, all of them, and nothing else.** `git
  add -A` sweeps up edits the user was in the middle of — `md/todo.md` is
  usually one. Every path *this work* touched goes in, related or not (the
  thirteenth rule); a file the user was editing does not, and is not an
  obstacle either. Workflow rule 2 asks for a commit per piece of work, not for
  a clean `git status`.
- **A modified file is a fact, not an obstacle.** If something here appears to
  need one of the commands above, stop and ask the user to run it themselves,
  saying what for. Reading — `git show`, `git diff`, `git log` — is always
  fine: `git show HEAD:assets/<file>` is how a user copy is checked without
  touching anything.

## The eighth hard rule: a preference is the editor's, a view's is the view's

There are two kinds of answer here and they never mix. A **preference** is
about the editor — the side the sidebar is on, the font, the pointer, the
scheme code is coloured with — and there is one of it for the program, in
`settings.json`, `editor.json`, `theme.json` and `colors.json`. What a **view**
draws — word wrap, the minimap, the current-line band, the gutter, the
whitespace dots, folding — is about the one view of the one file you are
reading through, and is never written to those files.

- **`AppState::settings()` is the editor's** and is the only way to read a
  preference; `AppState::metrics()` and `theme()` the same for how it is drawn.
  A window has no settings of its own — `Window` holds what it is *showing*
  (tabs, tree, folders, palette, dialog), never how the editor behaves. A
  second window is a second place you are working, not a second opinion about
  the program, so changing a preference in one changes it everywhere and the
  file says so (`sync_settings`, once a frame, coalesced).
- **A view's answers are `EditorView::prefs`** — `ViewPrefs`, nine `Option`s —
  and `None` is the load-bearing case: it means *this view has not said
  anything*, so it draws what the settings say and keeps following them when
  they change. Read one with `view.prefs.word_wrap(state.settings())`, never by
  reaching for `settings().word_wrap` where a view is in hand.
- **A toggle is about the view the keyboard is in.** `AppState::toggle_pref` is
  the only place one is set: it flips the *resolved* answer, and stores it only
  when it differs from the settings (`session::opinion`) — toggled back, the
  view has nothing to say again rather than an opinion that happens to agree. Nothing written to
  `settings.json`, ever. Changing a default is editing the file, which is the
  only way to say something about views that do not exist yet.
- **A view's answers travel with the file, not with the tab.** They are in
  `session.json` for what was open and in `places.bin` for where you have been
  lately, so a file you wrapped comes back wrapped after being closed. Only
  what was actually said is written down — a view that followed the defaults
  costs nothing in either file.
- **A read of the file may not undo any of it.** `apply_settings` replaces the
  settings and touches no view: the ones that never disagreed follow the new
  answer because they resolve through it, and the ones that did keep theirs
  because it is *theirs*. That is the sixth rule, per view.
- **A pinned view says so itself.** A hover always wraps and a scope name never
  does — `view.prefs.word_wrap = Some(true)` right where the popup is built,
  which is an answer, not a default being copied.
- **Zoom and the font are the process's**, however much they read as
  preferences: egui keeps one zoom factor and one glyph atlas per process.

## The other window rule: every window closes on its own

A window is a place you are working. Closing one closes *that* window —
whichever it is, whichever one opened it, and whether or not it was the first.
Only closing the last one is quitting, because there is nowhere left to look;
Quit closes them all.

- **Closing the last tab is closing the last window**, and it leaves the tab
  alone. There is nothing to look at afterwards either way, so the gesture is
  the same one — and the tab stays open, because `session.json` is written on
  the way out from what is open and a tab closed first cannot come back.
  Nothing is asked about unsaved work there: the session carries a dirty
  buffer's text whole, so quitting keeps it.
- **`close_window` is the judge of it.** No window is a parent of another and
  none of them inherits anything (`open_window` copies the folders on show,
  which is what it is *looking at*, and nothing else).
- **Unsaved work moves next door.** A buffer with work in it, and no view of it
  left anywhere else, goes to the window worked in most recently of the ones
  staying (`focus_order`), keeping its carets, scroll and undo. A rope another
  window is also showing is not at risk and does not move. So unsaved work walks from window to window as they
  close, and the question is asked when the last one goes — which is the only
  moment there is nowhere for it to go.
- **The root viewport is the one asymmetry, and it is the platform's.** egui's
  root is the window winit made at startup: it cannot be hidden (the Wayland
  backend says so in as many words) and closing it ends the process. So
  `AppState::root` says which window it is *drawing*, and closing that window
  hands the root to a survivor — the frame loop withdraws the close request and
  the editor decides. Nothing else about that window is special.

## The ninth hard rule: the screen is the user's

Never take a screenshot to check your work, and never drive the desktop to set
one up. The machine is being used by somebody: a screenshot means raising
windows, stealing focus, moving their pointer and typing into whatever is in
front, in the middle of what they were doing. A change of yours is not a reason
to take it over.

- **Verify by the things that answer without a screen:** `make check`, the
  tests, and reading the code you changed. A layout you cannot be sure of from
  the code is a layout to reason about at the widget until you can — that
  reasoning belongs in a comment there anyway.
- **Nothing that synthesises input.** No `uinput`, no `xdotool`/`ydotool`/
  `wtype`, no clicking, no key injection, no window activation, no screen
  capture (`spectacle`, `grim`, `import`, …), whatever the desktop allows.
- **Say what you could not check.** "Built, installed, not looked at" is an
  honest report and the user has the window open anyway. A guess dressed as a
  verification is the thing this rule exists to stop.
- **Running the editor is still fine** when the *user* asks for it — `make run`
  puts it in front of them to look at. What is theirs is the looking.

## The tenth hard rule: Enter never destroys anything

A dialog arrives on top of whatever the user was doing, and Enter is the key
most likely to be already on its way down when it does. So the answer the
keyboard starts on is always the one that cannot be taken back — never the
delete, the overwrite, the discard, the reset.

- **`Dialog::default` is the safe answer.** In a `confirm` it is Cancel, which
  is what Escape does too; where there is a third way out it is the one that
  loses nothing (Keep Both, Keep Mine). Losing work takes a click or a Tab
  first — a decision, not a keystroke aimed at what the dialog covered up.
- **What Enter does is on the screen.** A button takes the focus on the frame
  the dialog goes up, and the focused button is the one drawn lit and ringed.
  A dialog where the user has to guess, or press Tab to find out, is the bug.
- **The key follows the ring, not the other way round.** Enter is left to the
  focused button (egui makes it a click); it is not intercepted and mapped to
  an index, or Tab would move the ring and not the meaning. Escape is the
  dialog's own and is consumed.
- **A new question is asked the same way** — `AppState::ask`, buttons in the
  order they are drawn, affirmative first, `default` on the safe one. Never a
  native message box, which answers to the desktop's habits about Enter rather
  than to this rule.

## The eleventh hard rule: the user folder is the user's

Never write anything in `<install>/user/`. Not a new default, not a template
that gained an entry, not a file that "is only an untouched copy anyway". The
user keeps that folder and resets it themselves.

- **Change `assets/` only.** That is the template, and it is in the repository.
- **Then say what changed**, in one line, so the user can merge or reset it.
- **Reading it is fine** — to see what they have. Writing, creating and
  deleting are not, whatever the file is.

## The twelfth hard rule: there is one version, and it is this one

Nothing here is kept so that an older build can still read it. There are no
released versions to be compatible with, no users on last month's binary, and
no file the editor writes that another program reads. A field written only for
a build that no longer exists is a field a reader has to know the precedence of,
and two ways of saying the same thing are one more thing that can disagree.

- **What is written is what is read.** One field per fact. Never a newer field
  beside the older one it replaces, never a fallback arm for "the file was
  written before this existed", never a `version` to branch on.
- **Change the format in place.** A rename, a reshape, a field deleted: change
  the struct and the code that fills it, and let a file already on disk lose
  that part. `session.json` is rewritten on exit, and the rest of the folder is
  the user's to edit or restore.
- **No migrations.** Not a file moved to where it lives now, not a folder
  relaid out on the next start, not an entry adopted out of the file it used to
  be in. Each is code that runs on every start of every install forever to fix
  a folder that stopped existing months ago, and has to be right about a layout
  nobody has any more. A file the editor no longer reads is left where it is,
  and the user moves it, edits it, or restores the defaults over it.
- **Say what a change costs**, in one line — "sessions written before this come
  back without their sidebar" — so the user knows what to expect on the next
  start.
- **Serde stays forgiving all the same**: every one of our files is
  `#[serde(default)]`, so an unknown field is ignored and a missing one is the
  default. That is for a *hand-edited* file, which is the only file with a right
  to be out of step, and it is not a licence to keep a field for an old build.

## The thirteenth hard rule: the tree is committed as it stands

**One commit, whatever is in the tree.** Never move code around to shape a
history — not reverting a change so another can go in first, not re-applying it
afterwards, not staging half a file, not extracting a prerequisite into a
commit of its own. Every one of those edits the user's working tree for the
sake of the log, and the log is not worth an edit the work did not ask for.

- **Unrelated things go in the same commit.** Two fixes, a fix and a document,
  a parser change and the tool that measured it — if they are in the tree when
  the work is done, they are in the commit. Say what is in it: a message can
  carry three paragraphs, and that costs nothing.
- **Never juggle the tree to split or order commits.** No `git add -p`, no
  writing a file back to an earlier state to commit around it, no committing a
  subset of the paths a change touched so the rest can follow. This is the
  seventh rule's other half: a revert-then-reapply is the likeliest way to lose
  part of the user's tree.
- **Correcting yourself is a commit like any other.** Say what was wrong and
  why the new one is right; do not amend it away or rewrite what is already in.
- **The work is done when it is done**, not when the commit looks tidy.

## The fourteenth hard rule: every answer is on the settings page

**A setting nobody can find is a setting that does not exist.** Everything the
editor keeps an *answer* in is a row in the settings window — `settings.json`,
`editor.json`, `theme.json`, `colors.json`, `lsp.json`, `language-tool.json`,
`git.json`, `find.json`, `format.json` — and a preference added tomorrow appears
there with no code written for it. Adding one is a field on the struct and a line in that
file's `DOCS`; the page reads the table and the value's own type and builds the
row.

- **Nothing on that page is a list of settings.** The name, the caption and the
  line saying what it does come out of `DOCS`, which is the table the file is
  *written* from — so the page cannot drift from the file. The only tables in
  `src/ui/settings.rs` are the answers a type cannot give: which strings are a
  fixed set, what a number's limits are, and which shapes have no row.
- **A limit on the page is the limit the editor enforces.** A drag that offers
  a number `clamped()` takes away is a drag that snaps back under the hand, so
  a new clamp is a new line in `range`.
- **Leaving something out is argued at the site, in the test.** `Kind::Skip`
  is for a shape a row cannot hold, and
  `every_setting_is_on_the_page_or_named_as_not` names every one of them —
  so a setting cannot go missing from the page by being forgotten, only by
  somebody writing its name down.
- **What is left out entirely is what an input *means* and what a menu
  *holds*** — the keymaps, the mousemaps and `menus/`. Those are a grammar and
  a tree, not answers, and `every_file_of_answers_is_on_the_page` makes a new
  file of ours fail to compile until somebody says which of the two it is.
- **The page edits, so the editor writes that file** — through `set_setting`,
  applied at once because a preview that is not in force is a lie, marked in
  `user_marks`, and written back once the hand stops (the sixth rule, which
  says why a read must never undo it).

## The other hard rule: everything is a command

Anything the user can invoke — from a menu, a button, a right-click, a
keystroke, the wheel — is a `Command` first and a piece of UI second. If a
feature could plausibly be triggered from more than one place, it does not get
a private code path in the widget that happens to expose it; it gets a
`Command` variant, a `parse` name, a `to_action` arm, and then the menu entry
or the button *resolves that command*.

Concretely, adding behaviour means:

- one `Command` variant + one `parse` arm + one `to_action_for` arm in
  `src/keymap/command.rs`, so it is bindable in `keymap.json` **and**
  `mousemap.json` without touching Rust;
- a row in `Command::catalogue()` when a person would go looking for it by
  name — that list *is* the menu bar, since there is no menu bar;
- a default binding in `assets/shortcuts/keymap.json` when it deserves a chord —
  or in `assets/shortcuts/keymap-tree.json` when it is about a row in the
  sidebar, in which case it also resolves to `None` unless
  `AppState::tree_has_keyboard`, which is what leaves the key for the editor;
- a line in the relevant `assets/menus/*.json` when it deserves a menu entry.

Never show a shortcut label in a menu, never call an `Action` constructor from a
menu when a command already resolves to it, and never build a feature that can
only be reached by clicking one specific pixel. A command that acts on
something the user pointed at reads `Target` (a tab, a path) and falls back to
what is active, so the same name works from a chord and from a right-click.

## The licence rule: a dependency that is not permissive cannot come in

Murci is **GPL-3.0-or-later, and also sold under a commercial licence**
(`LICENSE.md`). Both halves rest on the same fact: every dependency permits
proprietary redistribution, and the copyright in our own code is held by one
person. A single copyleft crate would end the second half — not make it
harder, end it — and the tests cannot catch that one.

- **Check the licence before adding a crate.** MIT, Apache-2.0, BSD, ISC,
  Zlib, Unicode-3.0, CC0, 0BSD, Unlicense, BSL-1.0 are fine; a crate offering a
  choice (`MIT OR Apache-2.0`) is fine. GPL, LGPL, AGPL, MPL, SSPL or a
  source-available licence is not, whatever it does — and neither is one with
  no licence at all.
- **GPL *3*, and that is forced.** `vendor/winit` and the crates under
  `Apache-2.0` in `THIRD-PARTY.md` are Apache-2.0 only, which GPLv3 can absorb and GPLv2 cannot. Nothing here may
  be relicensed to GPLv2, and nothing may take a dependency that requires it.
- **A new dependency is a row in `THIRD-PARTY.md`**, generated from
  `cargo metadata`, and Apache-2.0 §4 requires its notice terms to travel with
  what we ship. Say in the commit what came in and under what.
- **A contribution can only be taken with the right to relicense it.** A patch
  that is GPL-only can never go into a commercially licensed build, and that
  cannot be fixed later — it means finding the author again.

## Workflow rules (apply to every change)

1. **Rebuild and install after each change.** Run `make install` so the user
   never has to build manually — a plain `make` only refreshes
   `target/release/murci`, and the user runs the *installed* binary,
   which is `$INSTALL_DIR/murci` (`local.mk` names it, and `local.mk` is
   not committed — read it to find out where), so skipping the install means the
   change is invisible to them. `cargo build` (debug) is fine as a fast check
   mid-work, but finish with `make install`.
   Note: `cargo` may not be on `PATH` in a non-login shell; it lives in
   `~/.cargo/bin`, so use `PATH="$HOME/.cargo/bin:$PATH" make install`.
2. **Commit after each change** — *one* commit, holding whatever the tree
   holds, with a message describing what changed and why. Unrelated things in
   the tree go in with it; the thirteenth rule is why, and never rearrange code
   to split them out. Don't leave work uncommitted at the end of a task.
3. **Change the template, say what changed, and stop** — see the eleventh rule.
   `<install>/user/` is not ours to write.
4. **`make check` is the gate, and it is the whole of one.** Clippy over every
   target — which type-checks the binary, the tests and the build script, and
   must be clean, no warnings introduced — then `make test`, then the syntax
   tests if you touched them. It does not link a debug binary, because nobody
   runs one; what the user runs is the release build `make install` puts in
   place. Clippy alone type-checks the tests without running any of them, so
   for a while every self-check that enforces the rules on this page — every
   setting on the settings page, every target on `make help`, every `MURCI_*`
   in the README, the vendored patches still patched — sat outside the one
   command anybody is told to run. Twelve seconds is not a reason to have two
   gates.
   **Neither `make check` nor `cargo test` may touch the clipboard.** The
   clipboard is the user's, they are using it, and a test run is not a reason
   to throw away what they copied. Every test that takes it is `#[ignore]`d and
   runs only when asked for by name — `make clipboard`. A new one goes the same
   way, and puts back what it can when it is done.
5. **A patched dependency stays patched.** `vendor/` holds three, and all of
   them are invisible when lost: the build succeeds, the tests pass, and Ctrl+V
   silently stops seeing a clipboard that holds files, or a drag on Wayland
   goes back to being refused and invisible, or a line of colouring quietly
   costs twice what it should. `vendor/egui-winit` is upstream with a few lines
   changed; `vendor/winit` is upstream with three modules added: the
   `wl_data_device` its Wayland backend never had — both directions — and
   `xdg-session-management-v1`, without which no window comes back where it
   was left there;
   `vendor/syntect` is `next` — upstream's **master** with the open PRs worth
   having merged, and commits of ours on top — byte for byte, and `vendor/syntect/FORK.md`
   says which.
   Upgrading `eframe`, `egui`, `winit` or that crate is not done until the
   patch is back on the new version.
   - **Re-vendor and re-apply by hand**, following `vendor/PATCH.md` — which
     carries the diff, the exact commands and what to check. By hand on
     purpose: a stored patch that applies cleanly to a function upstream has
     rewritten is worse than a minute of reading it.
   - **The version must be the one `eframe` resolves** (`cargo tree -i
     egui-winit`, `cargo tree -i winit`), or cargo builds both and the patch
     does nothing.
   - **The guard is a test** — `the_vendored_backend_is_still_patched` and
     `the_vendored_windowing_is_still_patched` fail the moment a marker is
     gone, so a re-vendor that forgets one cannot reach a commit. Never delete a
     marker to make it pass. `vendor/syntect` needs no marker: what it carries
     is API the editor calls, so losing it fails the build, and
     `make syntect-drift` diffs the rest.
   - **`make bench` after touching `vendor/syntect`**, and say in the commit
     what a line costs before and after. The parser is the frame loop's
     supplier, and a change there that quietly doubles it is the kind nothing
     else notices.
   - **`make conformance` too.** Upstream's own test corpus — 8 MB of sample
     code in a couple of hundred languages, with the scopes each line should
     come out with written in its comments. It is the only thing that says what
     a definition is *supposed* to produce rather than what this code currently
     does, and it runs whole in about half a minute.
     **Every folder's count is asserted exactly**, by `EXPECTED` in
     `src/syntax/sublime.rs`, for whichever folders the run covered. It fails
     in both directions — a folder that got worse, and a folder that got
     *better* while the table still says what it used to — which is what makes
     a change say what it actually did. **Never edit a row to make a change
     pass**: put the new number in and say in the commit what moved it. Where
     the numbers stand is `FORK.md`'s to say, because a count repeated here is
     a count that goes stale.
     It also runs the prefilter against the engine on every search it skips,
     which has caught a real prefilter bug after everything else passed, and a
     parser hang — which looks exactly like slowness until you time it.
     `MURCI_CORPUS=Perl` narrows a run to one folder.
   - **Run `make clipboard` afterwards.** The patch exists so a clipboard
     holding files and no text can be pasted at all, and those tests are the
     only ones that touch a real clipboard — the guard proves the lines are
     there, and this proves they still do what they are for.
   - **Say so in the commit**, with the version moved from and to, so the next
     upgrade knows what it is following.
   - **A change to `vendor/syntect` is a commit on `next` first.** It is made
     in the clone, on `next`, and copied here from it; `make syntect-drift
     REF=next` proves the copy. It goes upstream with the others when the user
     decides, not as a PR of its own. `vendor/syntect/FORK.md`, "Sending a change upstream",
     has the steps and what upstream's CI runs that `make check` does not.

## Layout

```
README.md         what Murci is, what a clone needs to build it, the
                  `MURCI_*` table, and the two licences
COPYING           GPLv3, verbatim. LICENSE.md is the dual-licence statement
                  and THIRD-PARTY.md the attribution both licences owe
Makefile          every command, and `make help` reads it back out
tools/budget.sh   what the long targets run under, so none of them can hang
build.rs          fetches Sublime's own syntax definitions, rewrites what
                  `syntect` cannot read, links the set and compiles it in
src/
  main.rs         eframe bootstrap, CLI args (folder + files to open)
  hygiene.rs      what the *repository* has to keep true about itself: no
                  committed path names one machine, every target is on
                  `make help`, every `MURCI_*` is in the README
  app.rs          App: drains the action channel, renders the shell
  state/          AppState, Action, Document (rope), History (undo), Tab,
                  Derived<T>, file tree state
  keymap/         keymap/mousemap parsing, chord dispatch, Command vocabulary
  git/            what git can be asked, per repository: the Git menu's vocabulary
  user/           the user folder: settings, keymap, menus, session
  ui/             command palette, tab bar, sidebar host, status bar, theme
  panels/         the file tree: what the sidebar holds, and all it holds.
                  `Panel` stays a trait for the reason that matters: `&self`
  tabs/           TabContent trait + registry: editor
  workers/        fs walk/watch, syntax highlight, LSP client, git, desktop
  syntax/         language registry, .sublime-syntax set, scope -> color,
                  and `desugar.rs`, shared with `build.rs`
assets/           laid out as the user folder is, so a template and the file it
                  becomes are at the same path under a different root
  settings/       settings.json (the app) and editor.json (the code),
                  language-tool.json (+ -ignore.json), lsp.json, git.json,
                  find.json, format.json
  theme/          theme.json (the geometry) and colors.json (the interface's
                  colours, which follow the syntax scheme unless pinned)
  syntaxes-colors/  the README: where .tmTheme schemes are dropped in
  shortcuts/      keymap.json + mousemap.json: the default bindings, and
                  keymap-tree.json + mousemap-tree.json, the sidebar's own
  menus/          tab.json, editor.json, tree.json and widget.json: the
                  context menus — the last for text the editor is *showing*
                  rather than editing (a hover, the prose checker's report),
                  where copying it and looking it up are all there is to do —
                  plus git.json, the submenu two of them include by `file`
  session/        folders.json and language-tool.json, the empty lists a fresh
                  folder starts with
  syntaxes/, fonts/   the READMEs that make the drop-in folders exist
  fonts/MaterialSymbolsOutlined-Filled.ttf   the icon font, compiled in (`make icons`)
  fonts/NotoEmoji-Regular.ttf   the last fallback for an emoji, compiled in
                  with its licence beside it (`make emoji`, `workers/glyphs.rs`)
  desktop/        murci.{desktop,svg}: Linux desktop integration
.syntaxes/        the build's input, **committed**, so a
                  clone builds the set with no network at all. `make syntaxes`
                  drops the stamps to ask upstream for a fresh look, and what
                  comes back is a diff like any other — which is the point, a
                  definition changing under the colouring is a thing to read.
                  Upstream's definitions and the `.tmPreferences` beside them
                  (what each language calls a comment and how it indents),
                  `Tests/` (upstream's own sample code, read only by
                  `make conformance`), and `extra*/`, the third-party
                  definitions, schemes and licences `bat` curates — each keyed
                  by the commit it came from
vendor/           three dependencies of ours. `egui-winit` is a *patch* — a few
                  lines, so Ctrl+V is visible when the clipboard holds files
                  and no text. `winit` is a *patch* too — three modules. The
                  `wl_data_device` its Wayland backend never had: a file
                  dragged out of a file manager arrives there as it does
                  everywhere else, and a tab dragged out of the window is
                  carried by the compositor, which is the only thing on that
                  display server that can draw it where the pointer is. And
                  `xdg-session-management-v1`, the compositor's own memory of
                  where each window was, which is the only way one comes back
                  there — a client is never told where its windows are and
                  cannot put one anywhere.
                  Change sites are marked `MURCI PATCH`.
                  `vendor/PATCH.md` is why, for both. `syntect` is
                  upstream's **master**, not a release, with the open PRs
                  worth having merged and commits of ours on top; which ones is `vendor/syntect/FORK.md`'s to say
                  and deliberately not listed here, and `make syntect-drift`
                  is the diff.
```

The two roots line up on purpose: `assets/shortcuts/keymap.json` is written to
`<install>/user/shortcuts/keymap.json`, and the only files without a
counterpart are the ones the user never gets — the icon and emoji fonts and
the desktop entry, which is why they are off in folders of their own.

## The user folder

The editor is **portable**: everything it keeps lives beside the binary, in
`<install>/user/` (`$MURCI_USER_DIR` overrides; the platform's config
directory only when the install folder cannot be written to). It is laid out
exactly as `assets/` is — the tree above is the list — one folder per question
rather than anything at the top level: `settings/` for how the editor behaves,
`theme/` for how it looks and `syntaxes-colors/` for how the code looks,
`shortcuts/` and `menus/` for what an input means, `session/` for where you
were, and `syntaxes/` and `fonts/` for files the user drops in. A scheme or a
syntax of theirs is listed with a `user: ` prefix wherever it is named.

Three things about it are not in the tree:

- **`shortcuts/keymap-tree.json` and `mousemap-tree.json` are the same grammar
  over the same commands**, read *only while the file tree has the keyboard* —
  a bare Down is a row there and a line in the editor.
- **`session/` holds two files the editor writes for itself**: `places.bin`, a
  bounded cache of where it was in each file lately, and `undo.bin`, the undo
  and redo stacks of the files that were open, read only when somebody presses
  Ctrl+Z. Its `language-tool.json` is the files on this machine the prose
  checker is to leave alone.
- **It is created on demand from the templates compiled in from `assets/`, and
  an existing file is never rewritten.** A folder laid out the way an older
  build wanted is not migrated (the twelfth rule): what it holds that this
  build no longer reads simply sits there, and the templates it is missing are
  written beside it.

**"Theme" and "syntax colours" are two different things, the names are
load-bearing, and the line between them runs one way only.**

The *theme* is the **editor**: `theme/theme.json` is every gap, margin and
size the interface is laid out with — including the three that are dragged
rather than typed, the sidebar's width, the minimap's and the ceiling on a
popup — and `theme/colors.json` is every colour it is drawn in: the sidebar,
the tabs, the status line, the menus, the gutter, the caret, the page behind
the text. Both are the editor's (the eighth rule); neither has anything to do with
what the code is coloured with.

The *syntax colours* are the **code**: a `.tmTheme` in `syntaxes-colors/`,
named by `syntax_colors` in `editor.json`, with around thirty compiled in from
`two-face`. A scheme is a list of scope selectors with a colour each — there is
no table here mapping scopes onto slots of ours, which is why a scheme can
colour something this editor has never heard of, and why a diff is green and
red without anything in the code saying so.

**A scheme is asked exactly one question: what colour is text under this scope
stack.** It answers for the runs it recognises, in a document and in a popup
showing code, and for nothing else. Not the background behind them, not the
caret, not the selection, not the line numbers, not one pixel of the window
around them. `SyntaxColors::colors_of` answers `None` where the scheme has no
rule — through `style_mod_for_stack`, because `style_for_stack` would fill the
gap with the scheme's own foreground and there would be no way to tell "no
rule" from "a rule" — and the caller draws that text in `text`, the editor's
own colour for ordinary text. So a scheme written for a light page is still
readable here, and picking one never moves the furniture.

The rest, one line each: `settings.json` is the *application* (zoom, the font,
which side the sidebar is on, the pointer, the desktop) and `editor.json` the
*code* (font size, word wrap, the minimap, the caret, which syntax colours) —
one struct behind two files, both a window's the same way. `language-tool.json`
is how prose is checked, `lsp.json` what the language server is asked —
including how long the pointer rests on a word before it is asked at all —
`git.json` the argv the Git menu runs, one list of words per operation,
`find.json` the names a find-files walk goes past, `format.json` how a file is
laid out on the way to disk and by what — one switch for both ways of doing it,
the formatters the project itself uses first and the language server where none
of them matches — and `session.json` only what was open.

**Every file here is JSON with comments**, read through `user::jsonc` — `//`,
`/* … */` and a trailing comma. `settings.json`, `editor.json` and `theme.json`
are *written* by `user::documented` from a `DOCS` table, one line above each
entry saying what it does, so the documentation survives the editor rewriting
the file; a test fails if an entry is undescribed or the shipped template has
drifted (`MURCI_REGEN=1 cargo test` regenerates it).

Anything new the user should be able to configure belongs here, as a template
in `assets/` plus a loader in `src/user/`.

## `md/` is scaffolding, not documentation

A note in `md/` is working notes on something still open, and it is **meant to
be deleted**, not maintained: read it for what is *not done yet*, and shrink it
rather than growing it. It is gitignored, so anything in it somebody else needs
must move to `vendor/syntect/FORK.md`, to `AGENTS.md`, or into a comment at the
code — not stay there. `md/syntax.md` is what that looks like when it works: it
was shrunk to three numbers and then deleted, and the numbers are in `FORK.md`
under "Where the numbers stand".

That is the rule about documents generally. The rationale lives in the comments
at the code it explains, where it cannot drift out of step with it; a `.md`
beside the code is a second place to be wrong.

## How to find out what is colouring something wrong

**Ask Sublime Text first.** It is the only thing that says what a definition is
*supposed* to produce, there is an installation on this machine, and
`make oracle` puts a probe in it — `tools/sublime-oracle/` has the method, the
things that cost a run each, and what it has already settled. A change
justified by a probe and a per-language number is one somebody else can check;
one justified by reasoning about the documentation is not, and the documentation
is silent on interaction order, which is most of what is left. Then, for what an
oracle cannot answer:

0. **Narrow the corpus.** `make corpus LANG=Java` is one folder with every
   failure printed — column, wanted, got. `MURCI_CONFORMANCE=<file>`
   narrows to one file and keeps *every* failure rather than two.
1. **Read the build report.** `target/*/build/murci/*/out/sublimehq.report`
   names every skipped definition and every unresolved reference. The unlinked
   list once exposed an ordering bug the count alone hid.
   **One unresolved reference is expected and always there** — `Dockerfile
   (with bash) -> source.json/array`, which every build prints as a warning.
   It is the baseline, not something to investigate: what matters is the count
   going to two, which is why `build.rs` names them rather than only counting.
2. **Dump scope stacks per operation**, in a temporary `#[cfg(test)] mod` — per
   *op*, not the final stack, which is back at the root and says nothing. To
   identify the frames rather than just count them, print each level's
   `meta_scope` / `meta_content_scope` / `clear_scopes`: `Context` carries no
   name, and those three identify it well enough to find in the YAML.
3. **Compare against the tier.** `Syntaxes::tier_of` / `index_of` say which
   definition answered. "The wrong copy answered" looks identical to a broken
   definition until you check.
4. **Bisect the pipeline, not the code.** `MURCI_SYNTAXES_OFFLINE=1` pins
   the definitions; the staged files under `target/*/build/murci/*/out/packages/` are
   exactly what `syntect` was given — read those, not `.syntaxes/Packages/`.
   `build.rs` does not re-run for a change in `vendor/syntect`, so `touch
   build.rs` before measuring anything about how the set is *built*.
5. **Instrument with atomics** when the question is "how often" — four
   `AtomicUsize` counters in `regex.rs` produced the prefilter coverage numbers,
   printed from the bench and then removed.

**Measure before explaining.** Every time a number here was explained away
rather than measured, the explanation was wrong — the Bash "regression", the
scope-stack divergences, Batch File's family, Python's 967, Java's budget. Each
turned out to be narrower and more useful than the story about it.

**And two things the corpus cannot tell you.** Its 5,097 `@` assertions ask
about ST's *symbol index*, which neither `syntect` nor this editor has: they are
counted and printed by the run, never counted as passing. And nothing here has
ever been verified by looking at the editor running (the ninth rule) — the
answers come from `make check`, `make conformance`, `make bench`, `make oracle`
and reading the code.

## The corpus has a budget, and going over it means stop

`make conformance` and `make corpus LANG=X` run under `timeout
$(CORPUS_BUDGET)`, 300 seconds. The corpus is a couple of hundred files and
around 180,000 lines; on a release build the whole of it is well under a
minute. **When the budget fires it is not a slow machine — it is a parser
pathology, and the rule is:**

1. **Kill it.** A run that is going to take half an hour tells you nothing you
   cannot learn faster.
2. **Find out what is wrong**, with something bounded: `make corpus LANG=Java`
   is one language and the same budget, and `MURCI_CONFORMANCE=<file>` is
   one file. The per-file and per-folder numbers are what find these; a single
   figure over the whole corpus says nothing about which file ate it.
3. **Only then run the corpus again.** Raising `CORPUS_BUDGET` to make it pass
   is the one thing that is never the answer.

**And the same rule backwards: re-time before you believe a note.** A file
written down as too slow to run is a claim with a date on it, and this one had
gone stale — `syntax_test_java.java` was recorded as past 280 s, was the stated
reason the corpus could not run whole, and was believed for months. It is about
ten seconds, and had been for some while. A folder's worth of failures went
unmeasured behind a sentence nobody re-ran. Delete the workaround, not the
measurement: the clock is what says a file is slow.

**Always go through `cargo test`. Never reach into `target/release/deps/`.**
The editor binary sits there beside the test harnesses under names that differ
only by hash, so picking the newest by hand gets you the *editor* — which
ignores the arguments, never exits, and is indistinguishable from the parser
hanging. That produced three bogus measurements in one session, each of which
looked like data. `make corpus` exists so the path is never guessed. And build
before you measure: a stale harness answers questions about code you no longer
have.

## The syntax tests are on demand, and `make check` decides

**Every test that loads the compiled syntax set is `#[ignore]`d.** That is the
whole rule, and the question to ask of a new test: *does it load the set?*
Loading it is a few megabytes of `bincode` and there are two dozen such tests —
measured, `cargo test` goes 16.6s to 11.7s. The bigger reason is that it gives
the syntax work a *named* thing to run.

- **`make syntax-tests` runs them**: `cargo test -- --ignored` minus the ones
  with targets of their own — two read upstream's corpus (`make conformance`),
  the benchmarks (`make bench`, `make bench-frame`), one takes the clipboard
  (`make clipboard`).
- **`make check` runs them when they are relevant**, and says either way. It
  asks `git status` about `SYNTAX_SOURCES` in the Makefile — `build.rs`,
  `src/syntax/`, `src/workers/highlight.rs`, `src/user/syntax_colors.rs`,
  `vendor/syntect/` — so working on syntax runs them without anybody
  remembering, and working on anything else does not pay for them.
- **The reason is in the attribute** — `#[ignore = "loads the syntax set; run
  with `make syntax-tests`"]` — so a person who meets one is told what to run.
- **A test that does not load the set is not ignored.** The `fork_tests` build
  a set of one or two definitions out of a few lines of YAML, which costs
  nothing, and they are the ones that pin the parser's behaviour.

So a bare `cargo test` no longer proves the syntax pipeline. `make check` is
the gate that does, which is what workflow rule 4 already asks for.

## Adding things

- **A command, a shortcut or a context menu entry:** the checklist is in "the
  other hard rule" above, which is the same list. Two things only said here:
  menus carry captions only — chords live in the keymap and are never repeated
  in UI — and a menu entry needing a command that does not exist yet gets the
  `Command` variant first. A caption of exactly `{action}` is the *file* asking
  the command what it is about to do here (`Command::caption_for`), which is
  how a row reads "Uncomment Lines"; any other caption is the file's word and
  is never overwritten.
- **Something to say beside a tab — a search, a job, a question:** a shelf, not
  a sidebar panel. `src/state/shelf.rs` is the row under the tab bar and the
  answer goes in a *tab*, where it is a document: a list of paths, a find in
  files laid out as Sublime Text lays it out and saved back to the files it
  came from (`src/state/found.rs`), output from an install. That is what a panel could never be — a column eighteen
  characters wide holding cropped lines of code, reachable only by clicking one
  pixel of it. The sidebar is the file tree, and there is nothing to switch it
  to.
- **A tab type:** implement `TabContent` in `src/tabs/`, register it in
  `src/tabs/mod.rs`.
- **Syntax colours:** nothing to add — a scheme is a `.tmTheme` dropped into
  `syntaxes-colors/` and answers for itself (see "The user folder"). If the
  interface has to draw something in the colour of a kind of code — an icon
  beside a completion — it names a *scope*, and the scope goes in
  `user::syntax_colors::NAMED`.
- **A language:** usually nothing — every `.sublime-syntax` definition ships in
  one set (Sublime's and the third-party ones — the build report beside
  the set counts them) built at compile time (Sublime's own over `two-face`'s), and a file
  finds its own by extension or first line. Add a row to `Language` in
  `src/syntax/mod.rs` only when it also needs an LSP id or a menu entry, with a
  `syntax_name` the test in `src/syntax/sublime.rs` can find. A language nobody
  has a definition for is a `.sublime-syntax` dropped in
  `<install>/user/syntaxes/`, no rebuild.
  **Not a comment token, and not an indentation rule**: those come out of the
  language's own `.tmPreferences`, compiled to a dump beside the set and
  answered by `Syntaxes::rules_for`. `Language::line_comment` is only the
  fallback for the frames before the colourer has answered, and nothing new
  belongs in it.
- **An LSP server:** one row in `candidates` in `src/workers/lsp.rs` — a list
  per language, best first, and the first one installed wins. The row carries
  the steps that install it into the editor's own prefix — `{root}` is
  `servers/` beside the binary, `$MURCI_SERVERS_DIR` overrides —
  or a hint when the only way is a distro package. Never a global install,
  never root. Runtime override: `MURCI_LSP_<LANG>` (empty disables).
- **A preference:** a field on `Settings`, a line in `settings::APP_DOCS` or
  `settings::EDITOR_DOCS` — whichever file it belongs in, the application or
  the code — then `MURCI_REGEN=1 cargo test` to rewrite the template. It
  is on the settings page from that moment, which is the fourteenth rule; the
  same is true of a line in `lsp::DOCS`, `language_tool::DOCS`, `git::DOCS` or
  `find::DOCS`. A
  gap in the interface is the same, on `Metrics` and `theme::DOCS`, and a
  colour on `Colors` and its table. **Never a literal padding, size or colour
  in the middle of a widget**: every gap the interface leaves is in
  `theme.json` and every colour it is drawn in is in `colors.json`. A shade of
  one of those is fine — `theme.accent.gamma_multiply(0.08)` is the accent,
  faintly — because it moves when the colour it is a shade of does.
- **A `make` target:** the recipe, and a `##` comment on the line that
  introduces it saying what it does — that is what `make help` prints, and
  `every_make_target_is_on_the_help_list` fails on a target without one. If it
  can run long it goes through `$(BUDGET)` with a budget of its own, because
  nothing here is allowed to hang; if it cannot return at all it declines when
  stdout is not a terminal, the way `run` does.
- **An environment variable:** read it where it belongs, then add a row to the
  README's `MURCI_*` table saying what the default is — not only what the
  variable overrides. `every_environment_variable_is_in_the_readme` fails
  otherwise. `MURCI_LSP_<LANG>` is one row with a language on the end.
- **A list to pick from:** a `palette::Kind`, a way to build its `Row`s, and
  the `Action` a row resolves to — never a second widget that looks like the
  palette.
- **A question the user has to answer:** a `Dialog` raised with `AppState::ask`
  — buttons in the order they are drawn, each carrying its `Action`, `default`
  on the safe one (the tenth rule). Never a question about an empty buffer.
- **A popup:** it is a view like a tab — `AppState::open_popup` with a
  `TabContent`; `src/ui/popup.rs` only draws the frame around it. `Chrome` says
  what the editor inside draws (gutter, minimap); `transient` marks one the
  pointer opened, which never takes the keyboard.

## Commands

**`make help` is the list, and it is the only one.** It is generated from the
`Makefile` — a target is documented by the `##` comment on its own line — so a
catalogue kept here as well would be a second place to be wrong. Read it there;
what is written down here is only what a list of names cannot say.

- **Nothing here hangs, and that is enforced rather than hoped for.** Every
  long target runs under `tools/budget.sh`, which stops it at a budget and says
  which budget it was — a build, a test run, the corpus. A run that fires one
  is a hang until proven otherwise: find out what is wrong before raising it
  (see "the corpus has a budget" above, which is the same rule with numbers).
- **`make run` is the exception and it refuses to be run blindly.** It opens a
  window and does not return, so it declines unless stdout is a terminal.
  Never reach for `FORCE=1` to get around that from a script or an agent
  session: the way to verify a change is `make check`, and the ninth rule says
  why looking at the screen is the user's job and not yours.
- **`make check` is the gate** (workflow rule 4), and `make install` is what
  makes a change visible to the user (workflow rule 1).
- **Never reach into `target/release/deps/`.** The editor binary sits there
  beside the test harnesses under names that differ only by a hash, and picking
  the newest by hand gets you the editor — which ignores its arguments, never
  exits, and is indistinguishable from a hang. `make corpus` exists so that
  path is never guessed.

Config lives at `<install>/user/shortcuts/keymap.json` (layered over the compiled
defaults; `$MURCI_KEYMAP` overrides the path).
