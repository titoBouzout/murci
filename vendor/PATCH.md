# vendor/

Two dependencies of ours, and one file each says why.

- **`egui-winit`** — a *patch*: nine lines in one function, described below.
  Small enough that a description is the honest way to carry it.
- **`syntect`** — a *fork*: the parser is meaningfully different, and
  `vendor/syntect/FORK.md` is its record. Not a patch file, deliberately: the
  changes are too big for one to stay readable, a stored diff drifts against a
  function upstream has rewritten, and the point of a fork is that the source
  in front of you *is* the answer. Every change site is marked
  `TEXT-EDITOR FORK` so `grep` finds them all.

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
