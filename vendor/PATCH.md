# vendor/

Two dependencies with local changes, and one file each says why.

- [`egui-winit`](#vendoregui-winit): nine lines, so Ctrl+V is visible when the
  clipboard holds files and no text.
- [`syntect`](#vendorsyntect): four changes in the parser, so Sublime's
  definitions are read the way Sublime reads them and a line costs less to
  colour.

Both are wired up with

```toml
[patch.crates-io]
egui-winit = { path = "vendor/egui-winit" }
syntect = { path = "vendor/syntect" }
```

which is patching rather than renaming on purpose: `eframe` reaches
`egui-winit` and `two-face` reaches `syntect` without knowing, and a rename
would leave each of them building the published copy beside ours.

---

# vendor/egui-winit

A copy of the `egui-winit` crate with **one change, nine lines**, in one
function. Everything else is upstream byte for byte.

`Cargo.toml` points at it with

```toml
[patch.crates-io]
egui-winit = { path = "vendor/egui-winit" }
```

so `eframe` builds against this copy instead of the published one. Nothing in
`src/` of the editor refers to it.

Upstream is MIT OR Apache-2.0, © Emil Ernerfeldt and the egui contributors —
<https://github.com/emilk/egui/tree/main/crates/egui-winit>. The vendored
`Cargo.toml` carries the same license field it was published with.

## Why

`egui-winit` turns Ctrl+X, Ctrl+C and Ctrl+V into `Event::Cut`, `Event::Copy`
and `Event::Paste` and **returns without emitting the key press**. For cut and
copy that costs nothing: the event is pushed unconditionally, so a program can
read it and know the chord was struck. Paste is different — the event is pushed
only if the clipboard had *text* on it:

```rust
} else if is_paste_command(self.egui_input.modifiers, active_key) {
    if let Some(contents) = self.clipboard.get() {
        …push Event::Paste(contents)…
    }
    return;                      // <- upstream returns either way
}
```

A file manager's copy puts files on the clipboard and, on KDE at least, no text
at all:

```
$ wl-paste --list-types
text/uri-list
application/x-kde4-urilist
application/vnd.portal.filetransfer
application/x-kde-source-id
```

so `clipboard.get()` gives nothing, no event is pushed, and Ctrl+V arrives in
the program as **nothing whatsoever** — not a paste, not a key, not a modifier.
There is no event to react to and no chord to bind, so pasting files copied from
a file manager was impossible to implement, in the editor and in the sidebar
alike.

The patch lets the key event through in that one case. Then Ctrl+V is an
ordinary chord, `keymap.json` binds it to `paste` and `keymap-tree.json` to
`paste_files`, and `workers::os::paste_into` asks the clipboard what it is
actually holding.

It cannot paste twice: when the clipboard *has* text the event is pushed and the
function returns as before, so the chord never reaches the keymap and the editor
handles the paste event as it always did.

## The patch

In `vendor/egui-winit/src/lib.rs`, in `State::on_keyboard_input`, marked with a
`TEXT-EDITOR PATCH:` comment. As a diff against upstream 0.35.0:

```diff
                 } else if is_paste_command(self.egui_input.modifiers, active_key) {
+                    // TEXT-EDITOR PATCH: … (see the comment in the file)
                     if let Some(contents) = self.clipboard.get() {
                         let contents = contents.replace("\r\n", "\n");
                         if !contents.is_empty() {
                             self.egui_input.events.push(egui::Event::Paste(contents));
+                            return;
                         }
                     }
-                    return;
                 }
```

Three edits: move the `return` inside the `if !contents.is_empty()`, delete the
outer one, add the comment.

## Updating to a new egui version

The version here **must** be the exact one `eframe` resolves. If they differ,
cargo builds both and the patch does nothing.

1. Bump `eframe` in the root `Cargo.toml` and let it resolve:

   ```sh
   cargo update -p eframe
   cargo tree -i egui-winit          # says which version eframe wants
   ```

2. Fetch that version's source and replace this directory with it, keeping only
   what the crate needs to build:

   ```sh
   VERSION=0.36.0                    # whatever step 1 printed
   cargo fetch
   SRC=$(echo ~/.cargo/registry/src/*/egui-winit-$VERSION)
   rm -rf vendor/egui-winit
   cp -r "$SRC" vendor/egui-winit
   chmod -R u+w vendor/egui-winit
   rm -f vendor/egui-winit/Cargo.lock \
         vendor/egui-winit/Cargo.toml.orig \
         vendor/egui-winit/.cargo_vcs_info.json \
         vendor/egui-winit/.cargo-ok
   ```

3. Re-apply the patch above by hand — it is nine lines, and doing it by hand is
   how you find out that upstream has rewritten the function.

   ```sh
   grep -n "is_paste_command" vendor/egui-winit/src/lib.rs
   ```

4. Build and check that the patch is in force:

   ```sh
   cargo build
   cargo tree -i egui-winit          # must show the path, not a registry version
   cargo test the_vendored_backend   # the guard: see below
   ```

   `the_vendored_backend_is_still_patched` (in `src/keymap/mod.rs`) reads this
   file and fails if the marker is gone *or* if the `return` is back outside
   the branch that pushes the event — a re-vendor that drops the patch, and a
   re-apply that only puts the comment back. It is the reason a forgotten
   upgrade cannot reach a commit; never delete the marker to make it pass.

5. Run the clipboard tests, which are the only ones that take a real
   clipboard and the only ones that can say the patch still does what it is
   for:

   ```sh
   make clipboard
   ```

6. Then try it by hand, because the tests cannot press a key: copy a file in a
   file manager, press Ctrl+V in a document (the path should be typed out) and
   in the sidebar with a folder picked (the file should land there). Then copy
   some text somewhere and press Ctrl+V in a document — the text must arrive
   exactly once.

## If upstream fixes it

If a future `egui-winit` emits the key event when it has no text to paste — or
offers any other way to see the chord — delete this directory and the
`[patch.crates-io]` section, and nothing else changes: the bindings are already
ordinary bindings and `paste_into` already asks the clipboard itself.

## If you would rather not carry it

Delete `vendor/` and the `[patch.crates-io]` section, and delete the
`the_vendored_backend_is_still_patched` test with them. Everything keeps
working except the one thing the patch is for: Ctrl+V on a clipboard that
holds files and no text — a file manager's copy — which becomes unreachable,
because the backend swallows that chord and hands the program nothing.

If you want it back without the patch, bind another chord to `paste` and to
`paste_files`: `shift+insert` is the traditional one and is never intercepted
on Linux. The commands are unchanged, so it is two lines in the two keymaps and
nothing in Rust.


---

# vendor/syntect

A copy of the `syntect` crate, version **5.3.0**, with **four changes**, all in
`src/parsing/` and one of them a four-line addition to `src/dumps.rs`.
Everything else is upstream byte for byte, minus `examples/`, `tests/`,
`benches/` and their `Cargo.toml` sections, which reference test data the
published crate does not ship.

Upstream is MIT, © Tristan Hume and contributors —
<https://github.com/trishume/syntect>. `LICENSE.txt` is the one it was
published with.

`the_vendored_parser_is_still_patched` (in `src/syntax/sublime.rs`) looks for
each change by name in the file it lives in. Every one of them is invisible
when it is lost — the build succeeds, the set loads, files simply come out
coloured worse — which is exactly why the test is there.

## 1. `branch` / `fail` — `parser.rs`, `syntax_definition.rs`, `yaml_load.rs`, `syntax_set.rs`

Sublime lets a definition try one reading of what follows and take another when
it does not work out: `branch_point` names the place, `branch` lists the
readings, and a `fail` anywhere inside the one being tried rewinds and starts
the next. Twenty of upstream's definitions use it, and they are the ones that
matter — CSS, JavaScript, TypeScript, Python, Markdown, Go, Java, C#, Bash.

Upstream `syntect` does not read any of it. The keys are unknown, so the rule
matches, does nothing, and the parser carries on in a context it should have
left. `color: red` came out `invalid.illegal.unexpected-token`, and
`(a: number) => a` was a parenthesised group.

What was added:

- `MatchOperation::Branch { point, contexts }` and `MatchOperation::Fail(name)`,
  **appended after the existing variants**. `bincode` writes an enum as its
  variant index and `two-face` ships a dump built by an unmodified `syntect`,
  so adding at the end leaves every index that dump uses meaning what it meant.
  Adding a *field* to a serialized struct does not have that property — see the
  note at the end.
- `ParseState::branches`, the branch points open on the line being parsed, and
  `ParseState::rewind`, which restores the stack, the prototype marks, the ops
  emitted so far and the position in the line, and clears the search cache —
  which holds "this pattern matches nowhere from here on", worked out from
  further along the line than the one being resumed from.
- `ParseState::open_branch`, which turns a branch into the `push` it currently
  means, so every other function sees an operation it already understood.

**The one difference from Sublime:** Sublime will rewind as far as 128 lines.
A parser handed one line at a time cannot un-emit the scopes of a line it has
already given back, so `branches` is cleared at the top of every `parse_line`
and a `fail` whose branch point was opened on an earlier line has no effect —
which is what Sublime does for a branch point no longer on the stack.

## 2. The literal prefilter — `regex.rs`

Colouring a line costs one regex search per pattern in the context stack, and a
context has tens of them. Nearly all of those searches fail, and a backtracking
engine is an expensive way to establish that a line does not contain `struct`.

`Regex` gained a `Prefilter`: the literals every match of the pattern must
begin with, taken off the pattern string by `regex-syntax` — which was already
a dependency — and searched for with `memchr` or Aho-Corasick. A pattern whose
literal is absent from the rest of the line is not searched.

It is a *necessary* condition only, so nothing it says can add a match. And it
is checked rather than argued: on a debug build, every rejection is put to the
engine it skipped, and a disagreement between `regex-syntax` and Oniguruma
about what a pattern means fails there. Around half of Sublime's patterns get
no prefilter at all — Oniguruma has lookaround, possessive quantifiers and
`\h`, and `regex-syntax` parses none of them — and that is fine: no prefilter
means the search happens, exactly as before.

## 3. The region cloned once per token, not once per pattern — `parser.rs`

`ParseState::search` returned a cloned `Region` — a `Vec` allocation — and it
is called once per pattern per token. On a context of a hundred patterns that
is a hundred allocations for the one match that wins.

It now returns the span alone, and `find_best_match` fetches the winner's
region once, out of the cache the search already put it in. `BestMatch` is the
small struct that carries the candidate until then. A backreference pattern is
never cached — the pattern itself is different at every token — so its region
has nowhere to be looked up from later and is carried in `BestMatch::uncached`.

## 4. `dump_uncompressed_to_writer` — `dumps.rs`

Four lines. `dump_to_uncompressed_file` writes a `SyntaxSet` to a path; the
editor caches its merged set in one file with a fingerprint in front of the
dump, so that the two cannot be found disagreeing, and that needs somewhere to
write a dump that is not the start of a file.

## Moving it to a new version

1. Fetch the new `syntect` and copy it over `vendor/syntect`, then delete
   `examples/`, `tests/`, `benches/`, `Cargo.lock`, `Cargo.toml.orig`,
   `.cargo_vcs_info.json`, `.cargo-ok` and the dotfiles, and strip the
   `[[example]]`, `[[test]]`, `[[bench]]` and `[dev-dependencies]` sections
   from its `Cargo.toml`. Keep `assets/`: `default-syntaxes` includes it.
2. Add back to its `Cargo.toml`: `memchr` and `aho-corasick` as optional
   dependencies, both in the `parsing` feature.
3. Re-apply the four changes **by hand**, reading them out of this file. By
   hand on purpose: a stored patch that applies cleanly to a function upstream
   has rewritten is worse than a quarter of an hour of reading it.
4. The version must be the one `two-face` resolves (`cargo tree -i syntect`),
   or cargo builds both and the patch does nothing.
5. `cargo test`, which runs `the_vendored_parser_is_still_patched`, the
   branch/fail tests in `src/workers/highlight.rs` and — because a debug build
   has the assertion in it — the prefilter against the engine, on every line
   every test parses.
6. `make bench`, and say in the commit what a line costs before and after.
7. Say in the commit which version it moved from and to.

## What is still not implemented

**The five behaviours `version: 2` corrects** — how `embed_scope` stacks, what
`set` does with `meta_content_scope` and with `clear_scopes`, whether an embed's
escape gets the meta scopes, and whether `clear_scopes` accumulates across
several pushed contexts. `syntect` implements the version 1 reading of all
five, and 172 of upstream's 198 definitions declare version 2.

It is not implemented for a reason worth writing down. The parser would have to
know each syntax's version, and there is nowhere to put it: adding a field to
`SyntaxReference` or `Context` breaks `two-face`'s prebuilt dump outright — not
subtly, the deserializer reads a length out of the wrong bytes and tries to
allocate five exabytes. (Try it; that is what happens.) `two-face` cannot be
dropped either, because it is where the hundred-odd languages Sublime ships no
definition for come from, and its YAML sources are not published — only the
dump.

There is a way round it — a version table kept beside the set and threaded
through `parse_line` — but the five behaviours are subtle scope-stacking
corrections that cannot be verified here against the thing that defines them,
and getting one wrong quietly recolours every file of that language. Version 1
is at least the reading `syntect`, `bat` and everything built on them have used
for years. If this is ever done, do it with Sublime open beside it.
