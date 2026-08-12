# text-editor

A native, multiplatform code editor in pure Rust: `eframe`/`egui` shell with a
a command palette, tab bar, flippable sidebar with pluggable panels, a lazy file tree,
and a custom viewport-virtualized editor widget with Sublime-syntax highlighting
and an LSP client.

There is no design document: the rationale lives in the comments at the code it
explains, where it cannot drift out of step with it. Read the file you are
changing, and leave the reasoning there.

## The hard rule: fast, lazy, never stale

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
- **A window is a shell, not a place documents live.** `windows` holds tab
  bars, sidebars, status lines and the workspace that window is working in;
  `docs` and `views` are one map each for the whole program. So a file open in two windows is one rope with two sets of
  carets, and a second window is opened as a viewport of this process — never
  a second process, which could not share a rope. Anything a window owns goes
  in `Window`; anything a document owns must not.
- **This holds between processes too.** Starting the editor again is not a
  second editor: `ipc::handoff` runs before a window exists and gives the
  launch — folder, files, or nothing — to the process already running, which
  opens it and raises itself. Only when no process answers (no runtime
  directory, no unix sockets, two cold launches racing) do two exist, and then
  `open_path` claims each path through the ipc worker before reading; a path
  another *process* holds is not opened here, it is handed to that process,
  which shows it and raises the window that has it. A file stops being ours
  when its last view closes and on exit.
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
  `self_writes`, `conflicts`, `close_after_save`, the reopen list, the sidebar's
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
  `self_writes`, and the notification it causes is dropped: re-reading it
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
  usually one — so the paths are named. Every path *this work* touched goes in,
  related to each other or not (the thirteenth rule); a file the user was
  editing does not, and is not an obstacle either. Workflow rule 2 asks for a
  commit per piece of work, not for a clean `git status`.
- **A modified file is a fact, not an obstacle.** If something here appears to
  need one of the commands above, stop and ask the user to run it themselves,
  saying what for. Reading — `git show`, `git diff`, `git log` — is always
  fine; per workflow rule 3, `git show HEAD:assets/<file>` is how a user copy
  is checked without touching anything.

## The eighth hard rule: a preference belongs to a window

`settings.json` and `editor.json` are where a window *starts*, not what every
window is. Zoom, word wrap, the minimap, the syntax colours, the side the
sidebar is on — each is a
choice about the window you are looking at, and a second window is a second
place you are working, not a second opinion about the program.

- **`AppState::settings()` is this window's** (`Window::settings`), and it is
  the only way to read a preference. There is no program-wide answer to "is
  word wrap on". `AppState::defaults` is the *file*, and is read for exactly
  two things: what a window with no parent starts from, and what says which of
  a window's answers are its own.
- **`theme.json` is a window's too**, for the numbers in it that a drag can
  change, and so is `colors.json` — though nothing in the editor writes that
  one, so a window's colours are exactly what the table in `user::colors` and
  that file come to, and there is nothing to rebase. `AppState::metrics()` is this window's geometry and
  `AppState::theme_defaults` is the file, with `theme::overrides` and
  `theme::rebase` saying the same thing `settings::` does — so a sidebar
  dragged wider here is not the other window being asked anything, and a hand
  edit still reaches the window that never dragged it.
- **A window inherits, then branches.** `open_window` copies the settings and
  the colours of the window it was opened from; from then on the two disagree
  freely. A window's own answers are worked out, never tracked: they are the
  ones that differ from `defaults` (`settings::overrides`), so there is no flag
  per setting and nothing that can go stale.
- **A read of the file may not undo them.** `apply_settings` rebases every
  window — the new value where it agreed with the old file, its own where it
  did not — so a hand edit reaches the windows that never disagreed and none of
  the ones that did. That is the sixth rule, per window.
- **The first window is the one the file follows** (`file_settings`), which is
  what a single-window editor has always done; every other window's are carried
  across a restart by `session.json`, as overrides. Once it is closed nothing
  writes the file: a window closing is not the user saying its answers should
  become everyone's.
- **The exceptions are the ones that are not about a window.** A syntax pinned
  to an extension is about a file type, and that file may be open in the other
  window: `set_everywhere`, with the reason at the site. Zoom and the font are
  the other way round — per window in state, but applied to whichever window is
  focused, because egui keeps one zoom factor and one glyph atlas per process.

## The ninth hard rule: the screen is the user's

Never take a screenshot to check your work, and never drive the desktop to set
one up. The machine this runs on is being used by somebody: a screenshot means
raising windows, stealing focus, moving their pointer and typing into whatever
is in front — in the middle of what they were doing. It is theirs, and a change
of yours is not a reason to take it over.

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
- **A new question is asked the same way** — `AppState::ask` with the buttons
  in the order they are drawn, affirmative first, `default` on the safe one.
  Never a native message box, which answers to the desktop's habits about
  Enter, not to this rule.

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
  be in. Every one of them is code that runs on every start of every install
  forever to fix a folder that stopped existing months ago, and it has to be
  right about a layout nobody has any more. A file the editor no longer reads
  is left exactly where it is, and the user moves it, edits it, or restores the
  defaults over it.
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

- **Unrelated things go in the same commit.** Two fixes, a fix and a document, a
  parser change and the tool that measured it — if they are in the tree when
  the work is done, they are in the commit. Say what is in it: a message can
  carry three paragraphs, and that costs nothing.
- **Never juggle the tree to split or order commits.** No `git add -p`, no
  writing a file back to an earlier state to commit around it, no committing a
  subset of the paths a change touched so the rest can follow. This is the
  seventh rule's other half: the working tree is the user's, and a
  revert-then-reapply is the most likely way to lose part of it.
- **Correcting yourself is a commit like any other.** Say what was wrong and why
  the new one is right; do not amend it away, and do not rewrite what is already
  in.
- **The work is done when it is done**, not when the commit looks tidy. Finish
  the change, then commit what is there.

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

## Workflow rules (apply to every change)

1. **Rebuild and install after each change.** Run `make install` so the user
   never has to build manually — a plain `make` only refreshes
   `target/release/text-editor`, and the user runs the *installed* binary,
   which is `$INSTALL_DIR/text-editor` (`local.mk` names it; on this machine
   `/mnt/Data/Software/Linux/text-editor`), so skipping the install means the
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
4. Build must be clean — no warnings introduced. `make check` runs a debug build
   plus clippy.
   **Neither `make check` nor `cargo test` may touch the clipboard.** The
   clipboard is the user's, they are using it, and a test run is not a reason
   to throw away what they copied. Every test that takes it is `#[ignore]`d and
   runs only when asked for by name — `make clipboard`. A new one goes the same
   way, and puts back what it can when it is done.
5. **A patched dependency stays patched.** `vendor/` holds two, and both are
   invisible when they are lost: the build succeeds, the tests pass, and
   Ctrl+V silently stops seeing a clipboard that holds files, or a line of
   colouring quietly costs twice what it should. `vendor/egui-winit` is
   upstream with nine lines changed; `vendor/syntect` is upstream's **master**
   with four changes, one of which is the difference between an editor and an
   editor that hangs on a Perl file. So upgrading `eframe`, `egui` or that
   crate is not done until the patch is back on the new version.
   - **Re-vendor and re-apply by hand**, following `vendor/PATCH.md` — which
     carries the diff, the exact commands and what to check. By hand on
     purpose: a stored patch that applies cleanly to a function upstream has
     rewritten is worse than a minute of reading it.
   - **The version must be the one `eframe` resolves** (`cargo tree -i
     egui-winit`), or cargo builds both and the patch does nothing.
   - **The guard is a test** — `the_vendored_backend_is_still_patched` and
     `the_vendored_parser_is_still_patched` fail the moment a marker is gone,
     so a re-vendor that forgets one cannot reach a commit. Never delete a
     marker to make it pass.
   - **`make bench` after touching `vendor/syntect`**, and say in the commit
     what a line costs before and after. The parser is the frame loop's
     supplier, and a change there that quietly doubles it is the kind nothing
     else notices.
   - **`make conformance` too.** It runs upstream's own test corpus — 8 MB of
     sample code in a couple of hundred languages, with the scopes each line
     should come out with written in its comments. That is the only thing that
     says what a definition is *supposed* to produce, rather than what this
     code currently does: **2,978 of 584,426 assertions fail**, and 43 of its 45
     folders pass every one — all but one of those failures are Java's, which
     had no number at all until the file that was said to be too slow was timed
     and turned out not to be (`md/syntax.md` §2). It runs whole, in 37 seconds,
     with nothing left out.
     **Every folder's count is asserted exactly** — `EXPECTED`, one row per
     folder, checked for whichever folders the run covered. It fails in both
     directions: a folder that got worse, and a folder that got *better* while
     the table still says what it used to, which is what makes a change say
     what it actually did. Never edit a row to make a change pass; put the new
     number in and say in the commit what moved it. It also runs the prefilter
     against the engine on every search it skips, which is what caught a
     prefilter skipping a search it should not have, in OCaml, after
     everything else passed — and it is what found upstream's Perl hang, which
     looks exactly like slowness until you time it. `TEXTEDITOR_CORPUS=Perl`
     narrows a run to one folder when a file is behaving badly.
   - **Run `make clipboard` afterwards.** The patch exists so a clipboard
     holding files and no text can be pasted at all, and those tests are the
     only ones that touch a real clipboard — the guard proves the lines are
     there, and this proves they still do what they are for.
   - **Say so in the commit**, with the version moved from and to, so the next
     upgrade knows what it is following.

## Layout

```
build.rs          fetches Sublime's own syntax definitions, rewrites what
                  `syntect` cannot read, links the set and compiles it in
src/
  main.rs         eframe bootstrap, CLI args (folder + files to open)
  app.rs          App: drains the action channel, renders the shell
  state/          AppState, Action, Document (rope), History (undo), Tab,
                  Derived<T>, file tree state
  keymap/         keymap/mousemap parsing, chord dispatch, Command vocabulary
  git/            what git can be asked, per repository: the Git menu's vocabulary
  user/           the user folder: settings, keymap, menus, session
  ui/             command palette, tab bar, sidebar host, status bar, theme
  panels/         Panel trait + registry: filetree, search, diagnostics
  tabs/           TabContent trait + registry: editor, welcome
  workers/        fs walk/watch, syntax highlight, LSP client, git, desktop
  syntax/         language registry, .sublime-syntax set, scope -> color,
                  and `desugar.rs`, shared with `build.rs`
assets/           laid out as the user folder is, so a template and the file it
                  becomes are at the same path under a different root
  settings/       settings.json (the app) and editor.json (the code),
                  language-tool.json (+ -ignore.json), lsp.json, git.json
  theme/          theme.json (the geometry) and colors.json (the interface's
                  colours, which follow the syntax scheme unless pinned)
  syntaxes-colors/  the README: where .tmTheme schemes are dropped in
  shortcuts/      keymap.json + mousemap.json: the default bindings, and
                  keymap-tree.json + mousemap-tree.json, the sidebar's own
  menus/          tab.json, editor.json, tree.json: the context menus,
                  plus git.json, the submenu two of them include by `file`
  session/        folders.json and language-tool.json, the empty lists a fresh
                  folder starts with
  syntaxes/, fonts/   the READMEs that make the drop-in folders exist
  fonts/MaterialSymbolsOutlined-Filled.ttf   the icon font, compiled in (`make icons`)
  desktop/        text-editor.{desktop,svg}: Linux desktop integration
.syntaxes/        the build's cache: upstream's definitions and the
                  `.tmPreferences` beside them — what each language calls a
                  comment and how it indents — keyed by the
                  commit they came from, `Tests/` — upstream's own sample code
                  per language, not compiled into anything, read by
                  `make conformance` — and `extra/`, `extra-themes/`,
                  `extra-licences/`, the third-party definitions, schemes and
                  licences `bat` curates, keyed by its own commit. Untracked;
                  `make syntaxes` refreshes both
vendor/           two dependencies of ours. `egui-winit` is a *patch* — nine
                  lines, so Ctrl+V is visible when the clipboard holds files
                  and no text; `vendor/PATCH.md` is why. `syntect` is a *fork*
                  of upstream's **master**, not of a release: a literal
                  prefilter, a dump writer, a bound on the zero-width escape
                  that hangs the parser on Perl, and a `fail` with nowhere to
                  rewind to being a rule rather than a full stop. Its record is
                  `vendor/syntect/FORK.md`, and every change site is marked
                  `TEXT-EDITOR FORK` — grep is the diff.
```

The two roots line up on purpose: `assets/shortcuts/keymap.json` is written to
`<install>/user/shortcuts/keymap.json`, and the only files without a
counterpart are the ones the user never gets — the icon font and the desktop
entry, which is why they are off in folders of their own.

## The user folder

The editor is **portable**: everything it keeps lives beside the binary, in
`<install>/user/` (`$TEXTEDITOR_USER_DIR` overrides; the platform's config
directory only when the install folder cannot be written to). Nothing sits at
its top level: it is one folder per question, `settings/` (`settings.json`,
`language-tool.json` and the words it accepts in
`language-tool-ignore.json`, `lsp.json`, `git.json`) for how the editor
behaves — `settings.json` being the *application* and `editor.json` the
*code* — `theme/` (`theme.json` for the geometry and `colors.json` for the
interface's colours) for how the editor looks and `syntaxes-colors/` for how
the code looks, `shortcuts/` (`keymap.json`,
`mousemap.json`, and `keymap-tree.json` + `mousemap-tree.json`, which are the
same grammar over the same commands but read *only while the file tree has the
keyboard* — a bare Down is a row there and a line in the editor) and `menus/` (`tab.json`, `editor.json`, `tree.json`, and
`git.json`, which the last two pull in with `"file"`) for what
an input means, `session/` (`session.json`, `folders.json`,
`language-tool.json` — the files on this machine the prose checker is to leave
alone — and the two files
here the editor writes for itself: `places.bin`, a bounded binary cache of
where it was in each file it has been in lately, and `undo.bin`, the undo and
redo stacks of the files that were open, read only when somebody presses
Ctrl+Z) for where you were, and `syntaxes/` and
`fonts/` for files the user drops in. A scheme or a syntax of theirs is listed
with a `user: ` prefix wherever it is named.

**"Theme" and "syntax colours" are two different things, the names are
load-bearing, and the line between them runs one way only.**

The *theme* is the **editor**: `theme/theme.json` is every gap, margin and
size the interface is laid out with, and `theme/colors.json` is every colour it
is drawn in — the sidebar, the tabs, the status line, the menus, the gutter,
the caret, the page behind the text. Both are windows' (the eighth rule);
neither has anything to do with what the code is coloured with.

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

Preferences live in `settings.json` (zoom, the font, which side the sidebar is
on, the pointer, the desktop) and `editor.json` (font size, word wrap, the
minimap, the caret, which syntax colours) — one struct behind two files, as the
defaults a window starts from, per the eighth rule; geometry — every padding, margin and width, including the three
that are dragged rather than typed (the sidebar's width, the minimap's, the
ceiling on a popup) — in `theme.json`, which is a window's the same way and
written back the same way; how prose is checked in `language-tool.json`, and
what the language server is asked — including how long the pointer rests on a
word before it is asked at all — in `lsp.json`; the argv the Git menu runs, one
list of words per operation, in `git.json`;
the colours of the interface in `colors.json` and of the code in a scheme;
`session.json` holds only what was open. It is created on
demand from the compiled-in templates in `assets/`, and existing files are
never rewritten. A folder laid out the way an older build wanted is not
migrated — see the twelfth rule; what it holds that this build no longer reads
simply sits there, and the templates it is missing are written beside it.

**Every file here is JSON with comments**, read through `user::jsonc` — `//`,
`/* … */` and a trailing comma. `settings.json`, `editor.json` and
`theme.json` are *written*
by `user::documented` from a `DOCS` table, one line above each entry saying
what it does, so the documentation survives the editor rewriting the file and a
test fails if an entry is undescribed or the shipped template has drifted
(`TEXTEDITOR_REGEN=1 cargo test` regenerates it).

Anything new the user should be able to configure belongs here, as a template
in `assets/` plus a loader in `src/user/`.

## `md/` is scaffolding, not documentation

`md/syntax.md` and `md/syntax-plan.md` are working notes on the syntax work
that is still open, and they are **meant to be deleted**, not maintained. Each
has been cut down to what is genuinely outstanding; when the last of it is
addressed the file goes, and nothing is left behind describing code that has
moved on.

That is this project's rule about documents generally — the rationale lives in
the comments at the code it explains, where it cannot drift out of step with
it. A `.md` beside the code is a second place to be wrong. So: read them for
what is *not done yet*, put anything worth keeping into a comment at the site
or into `CLAUDE.md`, and shrink the file rather than growing it.

## The corpus has a budget, and going over it means stop

`make conformance` and `make corpus LANG=X` run under `timeout
$(CORPUS_BUDGET)`, 300 seconds. The corpus is 241 files and 155,000 lines; on
a release build that is a couple of minutes. **When the budget fires it is not
a slow machine — it is a parser pathology, and the rule is:**

1. **Kill it.** A run that is going to take half an hour tells you nothing you
   cannot learn faster.
2. **Find out what is wrong**, with something bounded: `make corpus LANG=Java`
   is one language and the same budget. `TEXTEDITOR_CORPUS` narrows the run;
   the per-language numbers are what found upstream's Markdown pathology, where
   one 9,939-line file was 28 seconds of a 35-second run.
3. **Only then run the corpus again.** Raising `CORPUS_BUDGET` to make it pass
   is the one thing that is never the answer.

**Always go through `cargo test`. Never reach into `target/release/deps/`.**
The editor binary sits there next to the test harnesses under names that differ
only by hash; picking the newest by hand gets you the *editor*, which ignores
the arguments, never exits, and is indistinguishable from the parser hanging.
That mistake produced three separate bogus measurements in one session —
including a sweep where all 46 languages "timed out" — and each one looked like
data. `make corpus` exists so the path is never guessed: cargo builds the
harness and cargo runs it.

**And that is also why the binary must always be built before it is measured.**
A stale harness answers questions about code you no longer have.

## The syntax tests are on demand, and `make check` decides

**Every test that loads the compiled syntax set is `#[ignore]`d.** That is the
whole rule, and it is the one to apply to a new test: *does it load the set?*
Loading it is a few megabytes of `bincode` and there are two dozen such tests.
Measured: `cargo test` goes 16.6s to 11.7s, and `make syntax-tests` is ~22s on
its own. That is a third off the run somebody working on the tab bar waits for
— worth having, and less than it might look like, which is why the second
reason matters more: it gives the syntax work a *named* thing to run, and
`make check` runs it exactly when it is relevant.

- **`make syntax-tests` runs them.** It is `cargo test -- --ignored` minus the five
  that have targets of their own — the two that read upstream's 8 MB corpus
  (`make conformance`), the two benchmarks (`make bench`) and the one that
  takes the user's clipboard (`make clipboard`).
- **`make check` runs them for you when they are relevant**, and says either
  way. It asks `git status` about `build.rs`, `src/syntax/`,
  `src/workers/highlight.rs`, `src/user/syntax_colors.rs` and `vendor/syntect/`
  — the `SYNTAX_SOURCES` list in the Makefile — and runs `make syntax-tests` if any
  of them is modified. So working on syntax runs the syntax tests without
  anybody having to remember, and working on anything else does not pay for
  them.
- **The reason is in the attribute**, not only here: the tests read
  `#[ignore = "loads the syntax set; run with `make syntax-tests`"]`, so a person who
  meets one in the file is told what to run.
- **A test that does not load the set is not ignored.** The `fork_tests` build
  a set of one or two definitions out of a few lines of YAML, which costs
  nothing; they run on every `cargo test` like anything else, and they are the
  ones that pin the parser's behaviour.

The cost of this arrangement is that a bare `cargo test` no longer proves the
syntax pipeline. `make check` is the gate that does, which is what workflow
rule 4 already asks for.

## Syntax: what is silent when broken, and how to find it

Each of these fails quietly — the build succeeds, the set loads, and files
simply come out coloured wrong. None of them has a test that names it.

| Invariant | Where it lives | What breaks it |
|---|---|---|
| A `ParseState` is only valid against the set its syntax came from | `Resolved { set, syntax }` | Handing the parser a syntax from one set and another set to resolve against. It does not fail — a context reference is an index, and the wrong set answers with whatever sits at it |
| Third-party, then Sublime, then the user | `build.rs` | Reordering. `find_id` takes the last match, so Sublime stops winning its own `scope:` lookups |
| Name and extension lookup is the *reverse* order | `Syntaxes::tiers` | Assuming set order and `resolve` order are the same. They are deliberately opposite |
| The prefilter is a necessary condition only | `regex.rs` | Making it decide a match rather than veto a search, or removing the `debug_assert` that checks it against the engine it skipped |
| A correction carries the line it is for | `ParseLineOutput::replayed` | Going back to a positional `Vec<Vec<_>>`. Pairing the i-th entry with the i-th buffered line put one line's ops on another's text, worth 1,800 failing assertions |
| A line's ops are provisional while a branch above it is open | `replayed`, `Buffered`/`correct` | Applying `ops` without the corrections. It is not what the line comes out as, and a scope stack built from it can be unbalanced — which is exactly how `syntax_test_js.js:791` sat broken behind a file nobody could run |
| The corpus is an oracle, and Sublime Text is *the* oracle | `make conformance`, `make oracle` | Pinning a behaviour with a hand-written definition and believing it over half a million assertions — or over the application |

**To investigate a colouring difference, ask Sublime Text first.** There is an
installation on this machine and `make oracle` puts a probe in it;
`tools/sublime-oracle/` and `vendor/syntect/FORK.md` have the method and what it
has already settled. A change justified by a probe and a per-language number is
one somebody else can check; one justified by reasoning about the documentation
is not — the documentation is silent on interaction order, which is most of what
is left. Then, for what an oracle cannot answer:

- `make corpus LANG=Java` is one folder with every failure printed — column,
  wanted, got. `TEXTEDITOR_CONFORMANCE=<file>` narrows to one file and keeps
  *every* failure rather than two.
- `target/*/build/text-editor-*/out/sublimehq.report` names every skipped
  definition and unresolved reference; the unlinked list once exposed an
  ordering bug the count alone hid.
- Dump scope stacks **per operation**, not the final one, which is back at the
  root and says nothing. `Context` carries no name, so print each level's
  `meta_scope` / `meta_content_scope` / `clear_scopes` to find it in the YAML.
- `Syntaxes::tier_of` / `index_of` say which definition answered. "The wrong
  copy answered" looks identical to a broken definition until you check.
- `build.rs` does not re-run for a change in `vendor/syntect`, so `touch
  build.rs` before measuring anything about how the set is *built*.

**Time it before you call it slow, and build it before you time it.** A parser
that hangs looks exactly like one that is slow until you put a clock on it. This
cuts both ways: `syntax_test_java.java` was written down as "past 280 s" and
believed for months, and when it was finally timed it was ten seconds — a whole
folder's failures went unmeasured because of a note nobody re-ran. The clock is
what says a file is slow, not a document.

**Measure before explaining.** Every time a number here was explained away
rather than measured, the explanation was wrong — the Bash "regression", the
scope-stack divergences, Batch File's family, Python's 967, Java's budget. Each
turned out to be narrower and more useful than the story about it.

## Non-negotiable invariants

These are what keep the editor from freezing; a change that breaks one is a bug
even if it compiles.

- **No work on the UI thread proportional to anything but visible pixels.** Not
  document length, not project file count, not match count.
- **`AppState` is mutated in exactly one place:** `AppState::apply(Action)`,
  driven by the drain loop at the top of the frame. No `Arc<Mutex<AppState>>`,
  no locking on the UI thread.
- **Workers never mutate.** They take owned snapshots and reply with `Action`s
  over a `crossbeam-channel`.
- **Panels and tab contents render through `&self`.** They read `Ctx` and return
  `Vec<Action>`. Keep it that way — it makes "a panel cannot mutate state mid
  render" a compile error rather than a convention.
- **Derived data is versioned.** `Derived<T>` carries the buffer version it was
  computed from; replies whose version no longer matches are dropped. Staleness
  stays in the derived layer (highlights, diagnostics), never in authoritative
  state.
- **Coalesce, don't queue.** One in-flight job per buffer; an edit arriving
  mid-job sets `dirty` and redispatches on completion.
- **Never walk or watch recursively.** Directories are listed one level at a
  time, on expand. File watches are non-recursive and exist only for directories
  currently on screen (`FileTree::visible_dirs`), installed on expand and
  dropped on collapse. `RecursiveMode::Recursive` must not reappear.

## Adding things

- **A command/shortcut:** one `Command` variant, one `parse` arm, one
  `to_action` arm in `src/keymap/command.rs`, a row in `Command::catalogue()`
  so the palette lists it, plus a default binding in
  `assets/shortcuts/keymap.json` (or `assets/shortcuts/mousemap.json` for a
  wheel chord). Menus carry captions only — chords live in the keymap and are
  not repeated in UI.
- **A context menu entry:** add it to the relevant `assets/menus/*.json` (and
  the user's copy, per rule 3). If it needs a command that does not exist yet,
  add the `Command` variant first; commands that act on what was right-clicked
  read `Target` in `Command::to_action_for`.
- **A panel:** implement `Panel` in `src/panels/`, register it in
  `src/panels/mod.rs`.
- **A tab type:** implement `TabContent` in `src/tabs/`, register it in
  `src/tabs/mod.rs`.
- **Syntax colours:** nothing to add. A scheme is a `.tmTheme` dropped into
  `syntaxes-colors/`, and what a scope comes to is the scheme's answer, never
  a table here. If the interface has to draw something in the colour of a kind
  of code — an icon beside a completion — it names a *scope*, and the scope
  goes in `user::syntax_colors::NAMED`.
- **A language:** usually nothing — around 390 `.sublime-syntax` definitions
  ship with the editor in one set built at compile time, Sublime's own over
  `two-face`'s, and a file finds its own by extension or first line. Add
  a row to `Language` in `src/syntax/mod.rs` only when it also needs an LSP id
  or a menu entry, and give it a `syntax_name` that the test in
  `src/syntax/sublime.rs` can find. A language nobody has a definition for is a
  `.sublime-syntax` dropped in `<install>/user/syntaxes/`, no rebuild.
  **Not a comment token, and not an indentation rule**: those come out of the
  language's own `.tmPreferences`, compiled to a dump beside the set and
  answered by `Syntaxes::rules_for`. `Language::line_comment` is only the
  fallback for the frames before the colourer has answered, and nothing new
  belongs in it.
- **An LSP server:** one row in `candidates` in `src/workers/lsp.rs` — a list
  per language, best first, and the first one installed wins. The row carries
  the steps that install it into the editor's own prefix — `{root}` is
  `servers/` beside the binary, `$TEXTEDITOR_SERVERS_DIR` overrides —
  or a hint when the only way is a distro package. Never a global install,
  never root. Runtime override: `TEXTEDITOR_LSP_<LANG>` (empty disables).
- **A preference:** a field on `Settings`, a line in `settings::APP_DOCS` or
  `settings::EDITOR_DOCS` — whichever file it belongs in, the application or
  the code — then `TEXTEDITOR_REGEN=1 cargo test` to rewrite the template. A
  gap in the interface is the same, on `Metrics` and `theme::DOCS`, and a
  colour on `Colors` and its table. **Never a literal padding, size or colour
  in the middle of a widget**: every gap the interface leaves is in
  `theme.json` and every colour it is drawn in is in `colors.json`. A shade of
  one of those is fine — `theme.accent.gamma_multiply(0.08)` is the accent,
  faintly — because it moves when the colour it is a shade of does.
- **A list to pick from:** a `palette::Kind`, a way to build its `Row`s, and
  the `Action` a row resolves to — never a second widget that looks like the
  palette.
- **A question the user has to answer:** a `Dialog` raised with `AppState::ask`,
  buttons in the order they are drawn, each carrying its `Action`. Never a
  native message box, and never a question about an empty buffer.
- **A popup:** it is a view like a tab — `AppState::open_popup` with a
  `TabContent`; `src/ui/popup.rs` only draws the frame around it. `Chrome` says
  what the editor inside draws (gutter, minimap); `transient` marks one the
  pointer opened, which never takes the keyboard.

## Commands

```sh
make            # release build
make run        # build, then open this folder in the editor
make check      # debug build + clippy, and the syntax tests if you have
                # touched anything they are about
make syntax-tests   # the syntax tests, which `cargo test` no longer runs
make bench      # what a line of colouring costs, in microseconds
make conformance # upstream's own test corpus: what this colours the way
                # Sublime says, and the prefilter checked against the engine
make clipboard  # the clipboard tests: they take the clipboard, so they are
                # `#[ignore]`d and never run by `cargo test` or `make check`
make install    # -> $INSTALL_DIR (one portable folder) plus a .desktop entry
```

Config lives at `<install>/user/shortcuts/keymap.json` (layered over the compiled
defaults; `$TEXTEDITOR_KEYMAP` overrides the path).
