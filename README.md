# Murci

A native, multiplatform code editor in pure Rust. `eframe`/`egui` shell, a
command palette, a tab bar, a sidebar holding a lazy file tree, and a viewport-virtualized editor widget with Sublime-syntax
highlighting and an LSP client.

Short for *murciélago* — a bat, which is what the icon is.

## Installing

**Ready-made**, for Linux, macOS and Windows: the
[nightly build](https://github.com/titoBouzout/murci/releases/tag/nightly),
made of every push that passes the tests, and the versions beside it under
[Releases](https://github.com/titoBouzout/murci/releases). Unpack it anywhere:
the folder is the whole editor. The builds are not signed, so Windows and macOS
ask before they open one; on a Mac, `xattr -dr com.apple.quarantine murci` in
the folder it was unpacked in answers for good.

**From the source:**

```sh
curl -fsSL https://raw.githubusercontent.com/titoBouzout/murci/master/install.sh | sh
```

It clones the repository, runs `make install` and deletes the clone. Arguments
go to `make`: `| sh -s -- INSTALL_DIR=/somewhere/murci`.

It needs **git, make, a C compiler and Rust**, plus `mold` on x86-64 Linux (Rust from
[rustup](https://rustup.rs), or your distribution if it is new enough — see
"What you need" below):

```sh
sudo dnf install git make gcc mold                    # Fedora
sudo apt install git make gcc mold                    # Debian, Ubuntu
xcode-select --install                                # macOS
curl --proto '=https' -sSf https://sh.rustup.rs | sh  # Rust, anywhere
```

Linux and macOS only: Windows has no `sh` or `make` to run it with, and has the
ready-made build above.

## Building

```sh
make help       # every command, what it costs, and which of them block
make            # release build -> target/release/murci
make install    # one portable folder -> INSTALL_DIR, plus a .desktop entry
```

**`make help` is the list.** It is generated from the `Makefile`, so it is the
only place the commands are written down and it cannot fall out of step with
them — this file does not repeat it, and neither does `AGENTS.md`.

Everything there is non-interactive and runs under a time budget, so a hang
stops with a message naming the budget rather than holding the terminal. The
one exception is `make run`, which opens a window and does not return; it
declines to start unless its output is a terminal, so a script or an agent
cannot strand itself on it (`make run FORCE=1` insists).

`make install` puts everything in **one folder**: the binary, and the `user/`,
`servers/` and `run/` folders the editor keeps beside it. Moving that folder
moves the editor and everything it knows; deleting it leaves nothing behind.
It defaults to `~/.local/opt/murci`; name your own in an untracked `local.mk`
(`INSTALL_DIR = /somewhere/murci`) or on the command line
(`make install INSTALL_DIR=/media/stick/murci`).

### What you need

- **A Rust toolchain**, as new as the newest `rust-version` among the
  dependencies (`cargo metadata` lists them); built and tested here with a
  current stable.
- **`mold`.** `.cargo/config.toml` links with it unconditionally
  (`dnf install mold`, `apt install mold`). Without it the build **fails at
  the link step** rather than falling back — deliberately, because the memory
  figures that file records are measured with it. Drop that `rustflags` line
  if you would rather use the default linker.
- **A C compiler.** `wayland-backend`, under winit, compiles a small C shim.
  The regex engine does not need one: it is Ferroni,
  Oniguruma ported to Rust. Nothing needs development headers: winit dlopens Wayland,
  X11 and xkbcommon at *runtime* (`wayland-dlopen`, `x11-dlopen`), so a
  desktop that runs anything else already has them.
- **`curl` at runtime**, for the prose checker (it is how a check reaches the
  LanguageTool server) and for **Update Sublime Syntaxes…**, which also needs
  `tar`. Linux, macOS and Windows all ship both.
- **`clippy`**, for `make check` only (`rustup component add clippy`, or your
  distribution's `clippy` package).
- **Network for crates.io**, once. Not for the syntax definitions: `.syntaxes/`
  is committed, so the compiled-in syntax set is built from
  what the clone already has. `make syntaxes` is what asks upstream for a
  fresh look; no other build does.

`.cargo/config.toml` also caps the build at six jobs, which is about memory
rather than speed — the comment there has the numbers. `cargo build -j16`
overrides it on a machine with the headroom.

## Checking your work

`make check` is the gate: clippy over every target, plus the syntax tests when
you have touched anything they are about. A plain `cargo test` does not prove
the syntax pipeline, because every test that loads the compiled syntax set is
`#[ignore]`d to keep an ordinary run fast — `make help` lists the targets that
do run them, along with the corpus, the benchmark and the clipboard tests.

## Configuring it

Everything the editor keeps lives in `user/` beside the binary — settings,
theme, keymap, menus, session — as JSON with comments, one folder per
question. The defaults are built in and never copied there: a file holds only
what you changed, read over the built-in answers, and "Default …" in the
palette shows each built-in file. "Edit …" makes your file when you first ask
for it. `$MURCI_USER_DIR` moves the whole folder;
the platform's config directory is used only when the install folder cannot be
written to.

The rest is drop-in: a `.sublime-syntax` in `user/syntaxes/` adds a language
with no rebuild, a `.tmTheme` or `.sublime-color-scheme` in
`user/color-schemes/` colours the code and its page (customize one the way
Sublime Text does, with a file of the same name), and
a font in `user/fonts/`.

## Environment

Nothing here has to be set — each names a default the editor is already using.

| variable | what it does |
| --- | --- |
| `MURCI_USER_DIR` | the whole user folder; otherwise `user/` beside the binary, and the platform's config folder only when that cannot be written to |
| `MURCI_KEYMAP` | the keymap file, overriding the one in the user folder |
| `MURCI_SERVERS_DIR` | where language servers are installed; otherwise `servers/` beside the binary |
| `MURCI_IPC_DIR` | where the socket that hands a launch to a running editor lives; otherwise `run/` beside the binary |
| `MURCI_LSP_<LANG>` | the command for one language's server — `MURCI_LSP_RUST="/path/to/rust-analyzer --flag"`. Empty disables that language's server |
| `MURCI_SYNTAXES_FETCH` | ask upstream for the syntax definitions while building — `make syntaxes` sets it; a build without it uses the committed ones |
| `MURCI_SYNTAXES_SOURCE` | where `build.rs` fetches Sublime's definitions from |
| `MURCI_CORPUS` | narrow a conformance run to one folder — `make corpus LANG=Java` sets it |
| `MURCI_CONFORMANCE` | narrow a conformance run to the files whose path contains this |
| `MURCI_REGEN` | rewrite the shipped templates from the `DOCS` tables instead of asserting they match: `MURCI_REGEN=1 cargo test` |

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
explains, where it cannot drift out of step with it. [`AGENTS.md`](AGENTS.md)
has the rules that hold across the whole program — what may not block the UI
thread, why there is never a single caret, why one file is never two buffers —
and the layout of the tree.
