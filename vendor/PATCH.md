# vendor/

Dependencies of ours, and what each one carries.

- **`egui-winit`** — a *patch*: a few lines in one function, described below.
  Small enough that a description is the honest way to carry it.
- **`winit`** — a *patch* too, and a bigger one: the Wayland backend gains the
  `wl_data_device` it never had, which is the whole of drag-and-drop on
  Wayland — into the window, and out of it. Two new modules and a handful of
  small edits, described below.
- **`ferroni`** — the published 2.9.2 with our open PR to it applied, byte for
  byte. Described below.
- **`syntect`** — upstream's master with the open PRs worth having merged,
  and commits of ours on top (`next` in the upstream clone), byte for byte, so each one that
  merges upstream is one fewer to carry. `vendor/syntect/FORK.md`
  says which, and `make syntect-drift` diffs it against the upstream clone.

All of them are wired up with

```toml
[patch.crates-io]
egui-winit = { path = "vendor/egui-winit" }
ferroni = { path = "vendor/ferroni" }
syntect = { path = "vendor/syntect" }
winit = { path = "vendor/winit" }
```

which is patching rather than renaming on purpose: `eframe` reaches
`egui-winit`, four crates reach `winit` and `syntect` reaches
`ferroni` without knowing, and a rename would leave each of them building the published
copy beside ours.


---

# vendor/winit

A copy of the `winit` crate with **three modules added and a handful of edits
around them**, nearly all in the Wayland backend. Every change site is marked `MURCI PATCH`, so
`grep -rn "MURCI PATCH" vendor/winit` is the diff. Everything else is
upstream 0.30.13 byte for byte.

`Cargo.toml` points at it with

```toml
[patch.crates-io]
winit = { path = "vendor/winit" }
```

so `eframe`, `egui-winit`, `glutin-winit` and `accesskit_winit` all build
against this copy. The editor itself names `winit` for one unrelated thing —
the `with_x11` / `with_wayland` extension traits behind `display_server` — and
gets this copy the same way.

Upstream is Apache-2.0, © The winit contributors and Pierre Krieger —
<https://github.com/rust-windowing/winit>.

## Why

Upstream 0.30's Wayland backend has no `wl_data_device` in it at all —
`grep -rn data_device` over the whole crate comes back empty. `wl_data_device`
is how a Wayland compositor offers a drag to a client, so without it the
compositor has nobody to offer one to: a file dragged out of Dolphin is refused
over the window, the file manager draws the "no" cursor, and the program is
never told a drop was attempted. `WindowEvent::HoveredFile`, `DroppedFile` and
`HoveredFileCancelled` are documented as X11, Windows and macOS only, and on
Wayland they are simply never sent.

Nothing above the backend can work around it, and nothing above it can even
*see* it: a drop that is refused before it reaches the program is
indistinguishable from a drop nobody made. `ui::dropped` was correct all along
and was never called.

The other direction is worse, because it is not an omission — it is what
Wayland is. A client is never told where its windows are on the desktop and has
no way to put one anywhere, so the trick every X11 program uses for the thing
under the pointer during a drag — a small borderless always-on-top window,
moved to follow it — cannot be done at all. `ui::Ghost::at` is `None` there and
says so. Dragging a tab out of the window worked and was *invisible* from the
window's edge onward, and a second window of the same process never heard about
the pointer either, because the first one holds it for as long as the button is
down. So a tab could not be dragged into another window on Wayland, and nothing
showed you why.

What Wayland offers instead is `wl_data_device.start_drag` with an **icon
surface**: you hand the compositor a picture and it draws it under the cursor
itself, over any window of anybody's, and it delivers `enter`/`leave`/`drop` to
whichever surface the pointer is over — ours included. That is both problems at
once, and it is the second module here.

The workaround for all of it was `"display_server": "x11"` in `settings.json`,
which runs the whole editor under XWayland and pays XWayland's scaling in every
window for it. That is a large price for one gesture.

## The patch

`sctk` — smithay-client-toolkit, which winit already depends on — implements
the protocol in full: `DataDeviceHandler`, `DataOfferHandler`, `ReadPipe`,
`accept`, `set_actions`, `receive`, `finish`. So this is not an implementation
of Wayland drag-and-drop; it is the wiring upstream never wrote.

1. **`src/platform_impl/linux/wayland/seat/data_device/mod.rs`** — new, and
   the whole of the behaviour. `enter` accepts `text/uri-list`, asks for copy,
   reads the list and pushes one `HoveredFile` per path; `leave` pushes
   `HoveredFileCancelled`; `drop_performed` reads the list again, pushes
   `DroppedFile` per path and then `finish`es the offer. The paths are handed
   on as they are written, never resolved on the thread that draws; the X11
   backend's `dnd.rs` is changed to do the same. Also an empty
   `DataSourceHandler`, because one macro delegates the whole protocol and the
   trait has to exist even though we never offer anything.

2. **`seat/mod.rs`** — `mod data_device;`, a `data_device` field on
   `WinitSeatState` (held alive, never read — dropping it releases the device
   and the compositor stops offering us drops), a `set_data_device` setter,
   taking one in `new_seat`, and `sctk::delegate_data_device!(WinitState);`.

3. **`state.rs`** — a `data_device_manager_state` field bound in
   `WinitState::new` before the seats are walked, a `dnd` field holding the
   drag currently over one of our windows, and the same device taken for the
   seats that already existed at startup.

4. **`seat/data_device/source.rs`** — new, and the drag *source*: an icon
   surface with an shm buffer the caller's picture is copied into, a
   `wl_data_source` that serves payloads handed over up front, and
   `start_drag`. Plus `DataSourceHandler`, which answers a target's request for
   the data and tears the drag down when it ends.

   It also puts an invisible layer surface (`zwlr_layer_shell_v1`) along the
   top edge of each screen while a drag that asked for it lasts. Nothing else
   says a drag was let go of there: the compositor names the surface under the
   pointer, never a position. Without the global, `at_top` is always false.

5. **`platform/wayland.rs`** — `start_drag`, `DragData`, `DragIcon` and
   `DragHandle`, the public API for it.

6. **`seat/pointer/mod.rs`** — record where the implicit pointer grab is: the
   surface a button went down on and the serial of the press.

7. **`Cargo.toml`** (and `Cargo.toml.orig`, kept in step) — `percent-encoding`
   added to the `wayland` feature. It was `x11`'s alone; the uri-list parser
   needs it, and both backends now do.

8. **`types/session.rs`** — new, and the third module: the client side of
   `xdg-session-management-v1`, generated from `protocols/`, a copy of
   upstream's XML. `wayland-protocols` 0.32 ships that XML and no Rust module
   for it, so the bindings are generated here exactly the way that crate
   generates its own — hence `wayland-scanner` in the `wayland` feature, and
   `protocols/xdg-session-management-v1.xml` beside the source.

   The state is bound in `state.rs` beside every other global, and
   `window/mod.rs` asks for each toplevel's place back **before the initial
   commit**, which is the only moment the protocol allows and the only moment
   a window's position can still be decided. `platform/wayland.rs` carries
   the three functions the editor calls: `set_session_id` before the event
   loop, `set_toplevel_name` before each window, and `session_id` on the way
   out.

   *Why:* a Wayland client is never told where its windows are and cannot put
   one anywhere — `set_outer_position` is a documented no-op here. So a
   program that restores its own session writes down a position it never
   learned and asks for one nobody honours, and every window comes back
   wherever the compositor's placement policy puts it: on KDE, the middle of
   the screen. This protocol inverts it — the compositor remembers, per named
   toplevel, and puts the window back as it is mapped. Measured against KWin
   6.7 with `WAYLAND_DEBUG=1`: `get_session(session_restore, <id>)` →
   `restored()`, `restore_toplevel(…, "window-1")` →
   `xdg_toplevel_session_v1.restored()` → an initial `xdg_toplevel.configure`
   carrying the size the window had last run rather than the one asked for.
   A compositor without the global binds nothing and every line of it does
   nothing.

9. **`types/xdg_activation.rs`**, **`window/mod.rs`**, **`platform/wayland.rs`**
   — `set_activation_token`, and the token used by the next `focus_window` or
   the next window made. Upstream's `focus_window` does nothing here, and it
   takes a token only for a window being made, by the attributes `eframe`
   builds. A launch handed to a running editor brings the desktop's token, and
   without it the window can only ask for attention.

10. **`src/platform_impl/windows/event_loop.rs`** — `short_of_hidden_bars`, used
   by `WM_NCCALCSIZE`: a window without decorations that is maximized leaves a
   sliver at an edge where a taskbar hides. The work area is the whole screen
   there, and a window over all of it keeps the taskbar from coming back.

11. **`src/platform_impl/windows/dark_mode.rs`**, **`event_loop.rs`** —
   `forget_apps_use_dark_mode`, called on `WM_SETTINGCHANGE` before the theme is
   asked for. Windows answers a process from memory until it is told to look
   again, so light or dark changed once, and announced once, went unnoticed.

Reading the list, and writing the answer to a target that asks for one, both
happen on the event loop's own thread, so both are bounded: `poll` with a
500 ms deadline, and a peer that never reads or never writes loses its drop
rather than hanging the window.

### Why `start_drag` is a free function

Because the surface a drag starts from **must** be the one the implicit pointer
grab is on, or the compositor kills the client for a protocol error. Winit
knows which that is — it is tracking the pointer — and a caller holding a
`Window` does not, and would guess wrong the moment there is a second window.
So the caller says what it is dragging and what it looks like, and the backend
answers the rest. It reaches the backend through a thread local holding owned
handles only, so nothing borrows `WinitState`, which the event loop has
borrowed mutably whenever a caller could be running.

### Why the end of a drag is polled

A drag *source* has no place in winit's event vocabulary on any backend.
Adding `WindowEvent` variants for it would put them in a public enum that every
program matching on window events has to know about — including
`vendor/egui-winit`, which would silently ignore them. `DragHandle` is two
atomics read once a frame instead.

### The mime type

`application/x-winit-drag` is offered beside `text/uri-list`, and the receiving
half prefers it. That is what makes a tab dropped on another of *our* windows
arrive as a tab — with its carets, its scroll and its undo — while the same tab
dropped on a file manager arrives as the file it is showing. The path it
carries is empty on purpose: what is in the air is already known to the program
that put it there, and all that is wanted from the compositor is *which window*
and *when*. It is named in two places — `src/app.rs` offers it through
`start_drag`, `mod.rs` prefers it — and the guard test checks they agree.

## Files a Mac opens the program with

Finder and the Dock name them in an event to the application's delegate, which
is winit's and answered none. `application:openURLs:` in
`platform_impl/macos/app_state.rs` does, and `set_open_handler` in
`platform/macos.rs` is where the program takes them. They come before the first
window when they are what started it, so they wait for the handler.

## Quit on a Mac

Quit in winit's own menu, which has ⌘Q before any window sees it, and in the
Dock end the program from inside AppKit. `applicationShouldTerminate:` in the
same delegate calls them off and tells the handler of `set_quit_handler`. A log
out, a restart and a shut down are let through: calling one off would stop it.

## Composing on a Mac

In `platform_impl/macos/view.rs`, all of it marked:

- Apple's Korean inserts the first letter typed into a program and starts
  composing at the second. The key is read again when that is what came of it.
  Upstream has the same in an open pull request.
- What is being composed becomes text when the keyboard's layout changes or a
  chord with ⌘ is struck: the first lost it, and the second never came.
- Composing that is called off is called off for the input method too.
- An input method left in the middle may still hand over, late, what became text
  that way: `is_said_again` keeps it from being written twice.
- What an input method writes between two keys takes the place of what was marked at
  once, or the next key would find it marked still and write it again.

- What is inserted with no key being read, from the list of emoji, dictation or a
  pen, is handed over (`is_reading_key`). Upstream writes only what a key does.

## Under a Mac's title bar

The window's buttons are the system's, over a tab bar of ours. In
`platform_impl/macos/view.rs`, `mouseDownCanMoveWindow` says no: the system
otherwise moves the window by whatever is dragged there, a tab included.

## A drag that ends before a Mac's program has seen it

In the same file `mouse_motion` leaves out what is outside the view with no button
down, and upstream asks which are down as it runs. To a program that was busy the
button is up by then, and a tab let go of outside was let go of inside: what the
event itself is decides (`is_dragged`).

## Text dragged from another program

winit knows of files alone. `WindowEvent::HoveredText` says where text is being
dragged over a window and `DroppedText` hands it over, on every system, once
`event::take_dropped_text` said that it is wanted; until then it is refused as
before. They are in each backend beside the files. `vendor/egui-winit` makes a
paste where it was let go of out of the second, as of a middle click, which every
field of egui takes. On Windows `IDropTarget` is declared as it is called: the
place comes by value, and upstream, which never reads it, has a pointer.

## Files dropped into an administrator's Murci

Windows keeps an ordinary program, Explorer among them, from calling the
`IDropTarget` of one with an administrator's rights. Such a process takes files
by `WM_DROPFILES` instead (`take_dropped_files` in `platform_impl/windows/drop_handler.rs`),
which is let through: with no word of them before they are let go of, and no text.

## The first click on a Mac

A click on a window that is not in front brings it there and does nothing else,
as in the system's own programs. egui does not say which it is to be, and winit
takes the click for one in the text: `create_winit_window_attributes` in
`vendor/egui-winit`, marked `MURCI PATCH:`, says no.

## Back from full screen on a Mac

A window without a title bar is given one for as long as it fills the screen.
Taking it away again took its height off the window now and then, so
`platform_impl/macos/window_delegate.rs` keeps the frame from before
(`saved_frame`) and puts it back.

## Updating to a new winit version

The version here **must** be the exact one `eframe` resolves. If they differ,
cargo builds both and the binary ends up with two event loops in it.

1. Bump `eframe` in the root `Cargo.toml` and let it resolve:

   ```sh
   cargo update -p eframe
   cargo tree -i winit               # says which version everything wants
   ```

2. Fetch that version's source and replace this directory with it:

   ```sh
   VERSION=…                         # whatever step 1 printed
   cargo fetch
   SRC=$(echo ~/.cargo/registry/src/*/winit-$VERSION)
   rm -rf vendor/winit
   cp -r "$SRC" vendor/winit
   chmod -R u+w vendor/winit
   rm -f vendor/winit/.cargo-ok vendor/winit/.cargo_vcs_info.json
   ```

3. **Check whether upstream has done it themselves first.** This patch exists
   only because it was missing:

   ```sh
   grep -rn "data_device" vendor/winit/src/platform_impl/linux/wayland/
   grep -rn "session_manager" vendor/winit/src/platform_impl/linux/wayland/
   ```

   Anything there means the feature has landed upstream — read what shape it
   arrived in, and see "If upstream fixes it" below. The same question for
   `wayland-protocols`: if it has grown an `xdg::session_management` module,
   use it and delete `protocols/` and the generated module in
   `types/session.rs`.

4. Otherwise re-apply the edits above by hand, and copy `protocols/` back.
   The three new modules are file copies; the rest are a few lines each, and
   doing them by hand is how you find out that `WinitState::new`, `SeatHandler`
   or the order of things in `Window::new` has been reshaped — the last one
   matters: the session request has to come before the initial commit.

5. Build and check the patch is in force:

   ```sh
   cargo build
   cargo tree -i winit               # must show the path, not a registry version
   cargo test the_vendored_windowing # the guard: see below
   ```

   `the_vendored_windowing_is_still_patched` (in `src/ui/mod.rs`) reads these
   files and fails if the marker is gone, if any of the three events stopped
   being produced, if no data device is taken per seat, if the manager is not
   bound, if the session is no longer bound or asked for before the commit, or
   if `percent-encoding` fell out of the `wayland` feature. It is the
   reason a forgotten re-vendor cannot reach a commit; never delete a marker to
   make it pass.

6. Then try it by hand, because no test here can drag anything. With
   `display_server` unset (or `"wayland"`) on a Wayland session:
   - drag a file out of a file manager onto the window — it should light up as
     a drop target while the pointer is over it, and open the file when let
     go. A folder becomes a root in the sidebar; several at once work too.
   - drag a tab out of the window — the tab itself should stay under the
     pointer over the desktop and over other programs, not vanish at the edge.
   - drag it into another window of the editor — that window should light up
     and take the tab, with its carets and its scroll.
   - let it go over the desktop — it should become a window of its own, the
     size of the one it came from; against the top of a screen, maximized.
   - drag a tab onto a file manager — it should copy the file, and the tab
     should stay where it is.

## If upstream fixes it

If a future `winit` implements Wayland drag-and-drop itself, read what shape it
arrived in before deleting anything — upstream's reworked API is not these
events. The receiving half unplugs cleanly: `ui::dropped` reads egui's
`dropped_files` and never knew where they came from. The source half has a
caller — `hand_to_compositor` in `src/app.rs`, and `ui::ghost_image` renders
the picture for it — so that is the part to read across to whatever upstream
offers.

## If you would rather not carry it

Delete the directory, the `[patch.crates-io]` line, the guard test, and
`hand_to_compositor` and `compositor_drag_ended` in `src/app.rs` with the call
to them. Everything keeps working except, on Wayland: dragging a file in from a
file manager, which goes back to being refused by the compositor; the ghost,
which goes back to vanishing at the window's edge; and dragging a tab into
another window, which goes back to landing wherever the timeout decides.
`"display_server": "x11"` in `settings.json` is the workaround all three had
before.

---

# vendor/egui-winit

A copy of the `egui-winit` crate with **a few small changes**: the
paste chord below, the Super key, a Mac's Control-click and a copy that fails (further down). Everything else is
upstream byte for byte.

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
`MURCI PATCH:` comment. As a diff against upstream 0.38.0, which has learnt to
paste an image when there is no text:

```diff
                 } else if is_paste_command(self.modifiers, active_key) {
+                    // MURCI PATCH: … (see the comment in the file)
                     if let Some(contents) = self.clipboard.get() {
                         let contents = contents.replace("\r\n", "\n");
                         if !contents.is_empty() {
                             self.egui_input.events.push(egui::Event::Paste(contents));
+                            return;
                         }
                     } else if let Some(image) = self.clipboard.get_image() {
                         …
                             .push(egui::Event::PasteImage(std::sync::Arc::new(image)));
+                        return;
                     }
-                    return;
                 }
```

A `return` after each event that is pushed, the outer one deleted, and the
comment: the chord falls through only when neither text nor an image was there.

## Keys that are not what they were

In `State::on_keyboard_input`, both marked `MURCI PATCH:`:

- Upstream takes a key by its place when it has no name for what it is now, for
  layouts without Latin letters. That is left to keys that write something:
  Menu made Compose, or any other key made one egui has no name for, was still
  Menu, and opened the context menu in the middle of a sequence.
- On Linux an arrow of the keypad with Shift held is a digit's key with Num Lock
  on: Shift was spent on making it an arrow, so it goes on without Shift and
  moves instead of selecting, as Windows has it.

## The Super key

Upstream sets `Modifiers::mac_cmd` only on a Mac and drops Super everywhere
else, and `Modifiers` has no other field to carry it, so a keymap on Linux or
Windows could not bind Super at all. In `State::on_event`, at
`WindowEvent::ModifiersChanged`, marked `MURCI PATCH:`:

```diff
-                self.modifiers.mac_cmd = is_mac && super_;
+                self.modifiers.mac_cmd = super_;
```

`command` is left alone, so Ctrl is still the shortcut key off a Mac. Super
held now also keeps a key from typing, as Ctrl does (`is_cmd` in
`on_keyboard_input` reads `mac_cmd`).

## Control-click on a Mac

On a Mac a click with Control held is the right button, and AppKit leaves it to
the program to say so: upstream passes it on as a left click. In
`State::on_mouse_button_input`, marked `MURCI PATCH:`, the left button pressed
with Control is `Secondary`, and so is its release, which `control_click`
remembers.

## Which window a viewport is

egui says nothing about the window behind a viewport, and a window's virtual
desktop can only be asked about by the number X11 or Windows knows it by. So
`State::take_egui_input`, marked `MURCI PATCH:`, leaves `native_window` in
egui's memory, where `workers::desktops::native_id` finds it. Wayland and a Mac
have no such number.

## Where a key was struck

`egui::Event::Key` says neither that a key is on the keypad nor which Control,
Shift, Alt or Super was held. `State::on_keyboard_input`, marked `MURCI PATCH:`,
leaves one number for each press in egui's memory, in the order of the events:
`side_of` says what its bits are, `keymap::Place` reads them, and
`ui::in_order` pairs them with the events. `WindowEvent::ModifiersChanged` and
losing the focus forget the modifiers let go of meanwhile.

egui has no key at all for the `*` of the keypad, so `on_keyboard_input` says
`F35` struck on the keypad, which no keyboard has: `keymap::MULTIPLY`.

## A frame nobody drew

While a window is hidden, or is late to be drawn as on a busy machine, `eframe`
runs the program's logic with no ui, and what comes out says nothing of an input
method. Upstream takes that for having nowhere to type and turns it off, which
throws away what was being composed. `State::handle_platform_output_inner`,
marked `MURCI PATCH:`, stops there when no pass was completed.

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
   VERSION=…                         # whatever step 1 printed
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

3. Re-apply the patches above by hand — they are a few lines, and doing it by hand is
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
offers any other way to see the chord — delete this directory and its
`[patch.crates-io]` line, and nothing else changes: the bindings are already
ordinary bindings and `paste_into` already asks the clipboard itself.

## If you would rather not carry it

Delete `vendor/egui-winit` and its `[patch.crates-io]` line, and delete the
`the_vendored_backend_is_still_patched` test with them. Everything keeps
working except the one thing the patch is for: Ctrl+V on a clipboard that
holds files and no text — a file manager's copy — which becomes unreachable,
because the backend swallows that chord and hands the program nothing.

If you want it back without the patch, bind another chord to `paste` and to
`paste_files`: `shift+insert` is the traditional one and is never intercepted
on Linux. The commands are unchanged, so it is two lines in the two keymaps and
nothing in Rust.


## A copy that fails

Windows lets one program at a time use the clipboard, and `Clipboard::set_text`
only logged that it was refused. It keeps the reason in `not_copied`, and
`State` leaves it in egui's memory under `murci_not_copied`, where `src/app.rs`
finds it on the next frame and tells the user.

---

# vendor/ferroni

The regex engine syntect searches with, as published (2.9.2), with
sebastian-software/ferroni#526 applied: `src/` is that PR's, byte for byte, so
there are no `MURCI PATCH` marks in it. `tests/`, `examples/` and their entries
in `Cargo.toml` are left out. Upstream is BSD-2-Clause —
<https://github.com/sebastian-software/ferroni>.

It is patched here and not in `vendor/syntect`: that is a copy of `next`, which
is a PR to syntect, and a change to another package has no place in it.

## Why

A compiled pattern kept the spare room its program had grown by, and its own
copy of tables most patterns share. Every pattern of the syntaxes in
`testdata/Packages` compiled: 89.8 MiB before and 66.3 after, JavaScript's own
3.5 and 1.5, in the same time.

## Moving it forward

When a release has #526, drop the folder and the `[patch]` line, and
`the_vendored_ferroni_is_still_patched` with them. Until then, take the version
`Cargo.lock` resolves and apply the PR to it.
