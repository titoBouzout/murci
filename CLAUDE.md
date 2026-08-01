# text-editor

A native, multiplatform code editor in pure Rust: `eframe`/`egui` shell with a
menu bar, tab bar, flippable sidebar with pluggable panels, a lazy file tree,
and a custom viewport-virtualized editor widget with tree-sitter highlighting
and an LSP client.

`IMPLEMENTATION.md` is the design document — architecture, rationale, status,
and known limitations. Read it before making structural changes, and keep it in
sync when a change invalidates something it says.

## Workflow rules (apply to every change)

1. **Rebuild after each change.** Run `make` (release build) so the user never
   has to build manually. If the change is in the app itself, `cargo build`
   (debug) is fine as a fast check, but finish with `make` so
   `target/release/text-editor` is current.
2. **Commit after each change.** One logical change per commit, with a message
   describing what changed and why. Don't batch unrelated changes into one
   commit, and don't leave work uncommitted at the end of a task.
3. Build must be clean — no warnings introduced. `make check` runs a debug build
   plus clippy.

## Layout

```
src/
  main.rs         eframe bootstrap, CLI args (folder + files to open)
  app.rs          App: drains the action channel, renders the shell
  state/          AppState, Action, Document (rope), Tab, Derived<T>, file tree state
  keymap/         keymap.json parsing, chord dispatch, Command vocabulary
  ui/             menu bar, tab bar, sidebar host, status bar, theme
  panels/         Panel trait + registry: filetree, search, diagnostics
  tabs/           TabContent trait + registry: editor, welcome
  workers/        fs walk/watch, tree-sitter highlight, LSP subprocess client
  syntax/         language registry, extension -> grammar, capture -> color
assets/
  keymap.json     compiled-in default keybindings
  text-editor.{desktop,svg}   Linux desktop integration
```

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

## Adding things

- **A command/shortcut:** one `Command` variant, one `parse` arm, one
  `to_action` arm in `src/keymap/command.rs`, plus a default binding in
  `assets/keymap.json`. Menus read their chord labels from the keymap, so no
  hardcoded shortcut text.
- **A panel:** implement `Panel` in `src/panels/`, register it in
  `src/panels/mod.rs`.
- **A tab type:** implement `TabContent` in `src/tabs/`, register it in
  `src/tabs/mod.rs`.
- **A language:** add the grammar to `Cargo.toml` and a row in the registry in
  `src/syntax/mod.rs`.
- **An LSP server:** one row in `spec_for` in `src/workers/lsp.rs`. Runtime
  override: `TEXTEDITOR_LSP_<LANG>` (empty value disables).

## Commands

```sh
make            # release build
make run        # build, then open this folder in the editor
make check      # debug build + clippy
make install    # -> ~/.local/bin plus .desktop/icon on Linux
```

Config lives at `~/.config/text-editor/keymap.json` (layered over the compiled
defaults; `$TEXTEDITOR_KEYMAP` overrides the path).
