# Murci

A native code editor for Linux, macOS and Windows, written in Rust.

- **Sublime Text's syntaxes and color schemes**, compiled in, and your own from
  a folder.
- **Language servers**: completion, hovers, problems, renames, go to definition.
  Murci offers to install most of them, beside itself.
- **Popups inside popups**: point at a word in a language server's answer and it
  is asked about too, as deep as you want to go.
- **Spelling and grammar**, by [LanguageTool](https://languagetool.org), in text
  and Markdown, and in the comments of any language you add. It asks a server you
  choose, which can be on your own machine.
- **Several carets everywhere**, and several windows onto the same files.
- **A sidebar that opens at once, with millions of folders under it**: a folder is
  read when you open it, and only the rows on screen are drawn.
- **Linked regions**: find in files opens its results in a tab where the lines
  are the lines of the files. Edit them there and the files change with them.
- **Go To Anything, find in files, a command palette**, and a Git menu.
- **Everything is a command**: any of them can have a key, a mouse button or a
  menu entry.
- **One folder**, when it is a download: the program and all it keeps. Move it and
  it all moves.

Short for *murciélago* — a bat, in memory of my cat Murci.

## Install

| System | How |
| --- | --- |
| Arch Linux | [`pacman`](#arch-linux) |
| Fedora, Red Hat 10 | [`dnf`](#fedora-and-red-hat) |
| Ubuntu 22.04, Debian 12 | [`apt`](#ubuntu-and-debian) |
| macOS | [Homebrew](#homebrew), or [a download](#download) |
| Windows, any other Linux | [a download](#download) |

Or [from source](#install-from-source), on all of them. Linux has to be about as
new as Ubuntu 22.04, and everywhere it needs OpenGL, which a virtual machine or a
remote session may not have.

Murci is used on Linux every day. On macOS and Windows it has hardly been used,
so please [say what is wrong](https://github.com/titoBouzout/murci/issues).

### Arch Linux

Once, to trust the key the packages are signed with:

```sh
curl -O https://raw.githubusercontent.com/titoBouzout/murci/master/distribution/murci.asc
sudo pacman-key --add murci.asc
sudo pacman-key --lsign-key 8ECA009674B652C4B70A63BA529C7373D3D805B2
```

At the end of `/etc/pacman.conf`:

```ini
[murci]
SigLevel = Required
Server = https://github.com/titoBouzout/murci/releases/download/pacman
```

And then:

```sh
sudo pacman -Syu murci
```

### Fedora and Red Hat

```sh
sudo curl -o /etc/yum.repos.d/murci.repo https://raw.githubusercontent.com/titoBouzout/murci/master/distribution/rpm/murci.repo
sudo dnf install murci
```

### Ubuntu and Debian

From Murci 1.0.1:

```sh
sudo curl --create-dirs -o /etc/apt/keyrings/murci.asc https://raw.githubusercontent.com/titoBouzout/murci/master/distribution/murci.asc
sudo curl -o /etc/apt/sources.list.d/murci.sources https://raw.githubusercontent.com/titoBouzout/murci/master/distribution/apt/murci.sources
sudo apt update && sudo apt install murci
```

### Homebrew

From Murci 1.0.1. A Mac builds it from source, which takes some minutes:

```sh
brew install titobouzout/murci/murci
```

### Download

**[The newest version](https://github.com/titoBouzout/murci/releases/latest)**, for
Windows and Linux on x86-64, and from Murci 1.0.1 for a Mac: `aarch64` is for Apple
chips and `x86_64` for Intel. There is no installer: unpack it in a folder you can
write to and start `murci` in it. On a Mac, that is `Murci.app`, which can go in
*Applications*.

- **To update**, unpack the new one over it. Your settings are kept. On Windows,
  close Murci first.
- **Windows warns** that it does not know who made it, since the builds are not
  signed: choose *More info*, then *Run anyway*.
- **A Mac refuses to open it** the first time, for the same reason: try once, then
  choose *Open Anyway* in *System Settings*, *Privacy & Security*. Homebrew builds
  it on your Mac, so there is no warning.
- **To check it**, with `SHA256SUMS` from the same page beside it:
  `sha256sum -c --ignore-missing SHA256SUMS`, or on a Mac
  `shasum -a 256 -c --ignore-missing SHA256SUMS`.

## Install from source

On Linux and macOS, with [what it needs](#what-it-needs):

```sh
git clone https://github.com/titoBouzout/murci.git
cd murci
./install.sh
```

It says what is missing, builds, and installs to `~/.local/opt/murci`. For
another folder:

```sh
./install.sh INSTALL_DIR=/somewhere/murci
```

To keep that answer, put `INSTALL_DIR = /somewhere/murci` in a file named
`local.mk`. On Linux, Murci is added to the applications menu too.

- **To update**, `git pull` and run it again.
- **To remove it**, `make uninstall` takes it out of the menu, and deleting the
  folder does the rest.
- **On a Mac**, `make app` puts `Murci.app` in `target/`, which is what Finder
  needs to open files with it.
- **On Windows**, `cargo build --release` makes `target\release\murci.exe`.

### What it needs

- **Rust**, a recent stable: from [rustup.rs](https://rustup.rs), or your
  distribution if its version is new enough. The build says so if it is not.
- **git, make and a C compiler**, and on x86-64 Linux the **`mold`** linker:

  ```sh
  sudo dnf install git make gcc mold    # Fedora
  sudo apt install git make gcc mold    # Debian, Ubuntu
  xcode-select --install                # macOS
  ```

  On Windows, the C++ build tools of Visual Studio, which `rustup` offers to
  install.
- **A network**, the first time, for the crates.

The build is held to a few jobs at once, for memory; `.cargo/config.toml` says
why, and `cargo build -j16` overrides it.

## Using it

- `Ctrl+Shift+P` (`⌘⇧P` on a Mac) is every command by name, with its key beside
  it.
- `Ctrl+P` (`⌘P`) goes to a file.
- **Settings…** in the palette, or `Ctrl+,` (`⌘,`), is a page with every setting
  on it.

From a shell:

```sh
murci src/main.rs:12:3    # a file, at a line and a column
murci folder              # a folder
git diff | murci -        # what comes through the pipe
murci --new-window file   # in a window of its own (-n)
murci --wait file         # returns once the file is closed (-w)
```

`murci --wait` is what `$EDITOR` and git's `core.editor` want.

### Programs it uses

Murci uses `git`, formatters and language servers you already have.

- **Language servers** it offers to install come with `npm`, `python3` or `curl`,
  whichever each is distributed with.
- **Spelling and grammar** need LanguageTool. **Install LanguageTool** in the
  palette, or the button on the status line, downloads it with a Java of its own,
  and it runs on your computer while Murci does. In `language-tool.json`,
  `server` names another instead, and `syntaxes` is what is checked.
- **Where it all is downloaded from** is **External Downloads** in the settings
  (`external.json`), for when an address has moved.

## Configuring it

What you change is kept in a folder of its own — settings, theme, keys, menus,
session — as JSON with comments:

| Installed | Folder |
| --- | --- |
| by a download, or from source | `user/`, beside the program |
| by a package manager | `~/.config/murci` on Linux, the system's own settings folder elsewhere |

`$MURCI_USER_DIR` names another. A file there holds only what differs from the
built-in one, which "Default …" in the palette shows and "Edit …" makes yours.

The rest is drop-in, with no rebuild:

- **A language**: a `.sublime-syntax` in `syntaxes/`.
- **A color scheme**: a `.tmTheme` or `.sublime-color-scheme` in
  `color-schemes/`. One of the same name customizes it, as in Sublime Text.
- **A font**: in `fonts/`, unless it is installed: then its name is enough.

## Working on it

```sh
make help       # every command, what it costs, and which of them block
make            # release build -> target/release/murci
make check      # lints and tests: the gate for every change
```

`make help` is the list; it is made from the `Makefile`. Everything runs under a
time budget, so a hang stops with a message. `make run` is the exception: it opens
the editor and waits, and only from a terminal.

A plain `cargo test` skips the tests that load the syntax set, to stay fast. `make
check` runs them when you have touched what they are about, and `make
syntax-tests` always. It needs `clippy` (`rustup component add clippy`, or your
distribution's package).

There is no design document: the reasons are in comments at the code they
explain. [`AGENTS.md`](AGENTS.md) has the rules that hold across the program —
what may not block the UI thread, why there is never a single caret, why one file
is never two buffers — and the layout of the tree.

## Environment

Nothing here has to be set — each names a default the editor is already using.

| variable | what it does |
| --- | --- |
| `MURCI_USER_DIR` | the whole user folder; otherwise `user/` beside the binary, and the platform's config folder only when that cannot be written to |
| `MURCI_KEYMAP` | the keymap file, overriding the one in the user folder |
| `MURCI_SERVERS_DIR` | where language servers and LanguageTool are installed; otherwise `servers/` beside the binary |
| `MURCI_IPC_DIR` | where the socket that hands a launch to a running editor lives; otherwise `run/` beside the binary, or a folder of the login session where that path is too long for a socket |
| `MURCI_LSP_<LANG>` | the command for one language's server — `MURCI_LSP_RUST="/path/to/rust-analyzer --flag"`, with quotes around what has a space in it. Empty disables that language's server |
| `MURCI_SYNTAXES_FETCH` | ask upstream for the syntax definitions while building — `make syntaxes` sets it; a build without it uses the committed ones |
| `MURCI_SYNTAXES_SOURCE` | where `build.rs` fetches Sublime's definitions from |
| `MURCI_CORPUS` | narrow a conformance run to one folder — `make corpus LANG=Java` sets it |
| `MURCI_CONFORMANCE` | narrow a conformance run to the files whose path contains this |
| `MURCI_BENCH_FILES` | the files `make bench-memory` and `make bench-open` open, separated by commas; otherwise one of the editor's own sources |
| `MURCI_WINDOWS_SSH` | what `ssh` is given to reach the Windows machine `make desktop-windows` checks on, as an administrator who is also logged into its desktop, and whom Windows lets through unasked while it runs; otherwise nothing is run |
| `MURCI_REGEN` | rewrite the shipped templates from the `DOCS` tables instead of asserting they match: `MURCI_REGEN=1 cargo test` |

## Licensing

Murci is **dual licensed**:

- **GNU General Public License, version 3 or later** — the source in this
  repository. Full text in [`COPYING`](COPYING).
- **A commercial licence**, for a use those terms do not suit.

[`LICENSE.md`](LICENSE.md) has both, and says what a contribution has to come
with. What this program redistributes — the crates, the vendored dependencies,
the syntax definitions and colour schemes compiled into the binary, and the
icon and emoji fonts — is other people's work under its own licence, listed in
[`THIRD-PARTY.md`](THIRD-PARTY.md).
