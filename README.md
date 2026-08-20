# Murci

A native, multiplatform code editor in pure Rust. `eframe`/`egui` shell, a
command palette, a tab bar, a flippable sidebar with pluggable panels, a lazy
file tree, and a viewport-virtualized editor widget with Sublime-syntax
highlighting and an LSP client.

Short for *murciélago* — a bat, which is what the icon is.

## Building

```sh
make            # release build -> target/release/murci
make run        # build, then open this folder in the editor
make install    # one portable folder -> INSTALL_DIR, plus a .desktop entry
```

`make install` puts everything in **one folder**: the binary, and the `user/`,
`servers/` and `run/` folders the editor keeps beside it. Moving that folder
moves the editor and everything it knows; deleting it leaves nothing behind.
It defaults to `~/.local/opt/murci`; name your own in an untracked `local.mk`
(`INSTALL_DIR = /somewhere/murci`) or on the command line
(`make install INSTALL_DIR=/media/stick/murci`).

### What you need

- **A Rust toolchain.** Edition 2024 and let-chains, so **1.88 or newer**;
  built and tested here with 1.97.
- **`mold`.** `.cargo/config.toml` links with it unconditionally
  (`dnf install mold`, `apt install mold`). Without it the build **fails at
  the link step** rather than falling back — deliberately, because the memory
  figures that file records are measured with it. Drop that `rustflags` line
  if you would rather use the default linker.
- **A C compiler.** `onig_sys` builds oniguruma from source — it is the regex
  engine the syntax definitions are matched with — and that is the only C in
  the tree. Nothing else needs development headers: winit dlopens Wayland,
  X11 and xkbcommon at *runtime* (`wayland-dlopen`, `x11-dlopen`), so a
  desktop that runs anything else already has them.
- **`clippy`**, for `make check` only (`rustup component add clippy`, or your
  distribution's `clippy` package).
- **Network for crates.io**, once. Not for the syntax definitions: `.syntaxes/`
  is committed, 1,100 files of it, so the compiled-in syntax set is built from
  what the clone already has. `make syntaxes` is what asks upstream for a
  fresh look, and `MURCI_SYNTAXES_OFFLINE=1` never asks at all.

`.cargo/config.toml` also caps the build at six jobs, which is about memory
rather than speed — the comment there has the numbers. `cargo build -j16`
overrides it on a machine with the headroom.

## Checking your work

```sh
make check         # clippy over every target, plus the syntax tests if you
                   # have touched anything they are about
make syntax-tests  # the tests that load the compiled syntax set
make conformance   # upstream's own corpus: what this colours the way Sublime
                   # says, ~180,000 lines in about half a minute
make corpus LANG=Java   # one language, every failure printed
make bench         # what a line of colouring costs, in microseconds
make clipboard     # the clipboard tests — they take the clipboard, so they
                   # are never part of an ordinary run
```

`make check` is the gate: a plain `cargo test` no longer proves the syntax
pipeline, because every test that loads the set is `#[ignore]`d to keep an
ordinary run fast.

## Configuring it

Everything the editor keeps lives in `user/` beside the binary — settings,
theme, keymap, menus, session — as JSON with comments, one folder per
question. It is created from the templates in `assets/` on first run, and an
existing file is never rewritten. `$MURCI_USER_DIR` moves the whole folder;
the platform's config directory is used only when the install folder cannot be
written to.

The rest is drop-in: a `.sublime-syntax` in `user/syntaxes/` adds a language
with no rebuild, a `.tmTheme` in `user/syntaxes-colors/` colours the code, and
a font in `user/fonts/`.

## Licensing

Murci is **dual licensed**:

- **GNU General Public License, version 3 or later** — the source in this
  repository. Full text in [`COPYING`](COPYING).
- **A commercial licence**, for a use those terms do not suit.

[`LICENSE.md`](LICENSE.md) has both, and says what a contribution has to come
with. What this program redistributes — the crates, the vendored dependencies,
the syntax definitions and colour schemes compiled into the binary, and the
icon font — is other people's work under its own licence, listed in
[`THIRD-PARTY.md`](THIRD-PARTY.md).

## Where the rest is written down

There is no design document. The rationale lives in comments at the code it
explains, where it cannot drift out of step with it. [`CLAUDE.md`](CLAUDE.md)
has the rules that hold across the whole program — what may not block the UI
thread, why there is never a single caret, why one file is never two buffers —
and the layout of the tree.
