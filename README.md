# Murci

A native code editor for Linux, macOS and Windows, written in Rust.

What sets it apart is less a list of features than a few decisions underneath
them, which every feature then gets for free.

## What it is built on

### One file is one buffer

A tab is a view of a file, never a copy of it. Open the same file in several tabs,
in several splits or windows, or by another name through a link, and there is one text with
one undo history: what you type in one is in all of them, and each keeps its own
carets and its own place. No tab holds an older version that a save could put on
top of your work.

- **Starting Murci again** hands the files to the Murci that is running, so a second
  launch is not a second copy either.
- **Search results are the files.** Find in files opens a tab whose lines *are* the
  lines of the files. Edit them there, with several carets if you like, and the
  files change with them.
- **A file that moves is still that file.** Rename it, or a folder above it, and the
  tab goes along with its unsaved text, its undo and its carets. Saving does not
  bring the old name back.

### Your work is not overwritten

- **Changed by another program** while you had unsaved text: Murci asks, and can show
  the differences first. It asks too when that happened while it was closed.
- **Deleted** while you had unsaved text: the tab stays, since it is the only copy.
- **Closed** with work in progress: it is there when you start again.
- **Enter is always the safe answer** in a question. Losing something takes choosing
  it.

### It remembers where you were

Every file comes back as you left it: its selections, how far it was scrolled and
what was folded. Its undo history comes back as well. That is not only for what was
open when Murci closed, but for files whose tab you closed, today or last week, and
after a restart. Undo is let go of when another program has changed the file since,
because it would no longer fit the text, and the oldest makes room for the newest.

### Split it any way you like

Drag a tab to a side of the page and the page splits there, with a tab bar of its
own. Drag one to a side of the new part and only that part splits, as many times as
you want. A tab goes from one bar to another in the same way, and the splits come
back when you start again.

### Popups are editors

What a language server answers opens in a popup, and the popup is the same editor as
a tab: select in it, copy from it, and point at a word in it to ask about that one
too. The answer opens one more popup, as deep as you want to go.

### Nothing is read until you look at it

- **The sidebar takes any folder**, and several of them. A folder is listed when you
  open it and never what is inside its folders, so your whole home folder opens as
  fast as a small project.
- **Only what is on screen is drawn**, and highlighted, however long the file is.
- **Nothing is indexed on the chance that you search.** Finding a file or a text looks
  when you ask.
- **Slow things happen elsewhere.** A disk, a server or Git that takes its time does
  not stop you typing.
- **A folder can hold many projects.** A language server is started for the project a
  file is in, not for the folder in the sidebar.

### There is no main caret

Every caret is a real one. Editing commands work at each of them, not only typing.

### Everything is a command

Any of them can have a key, a mouse button or a menu entry, and the command palette
finds them all by name.

## What comes with it

- **Spelling and grammar**, by [LanguageTool](https://languagetool.org): not only
  misspelled words, but wrong ones. It checks text and Markdown, and the comments of
  any language you add. One command installs it, and it runs on your own computer.
- **Language servers**: completion, hovers, problems, renames, go to definition.
  Murci offers to install most of them, beside itself. [Which ones](#languages).
- **Sublime Text's syntaxes and color schemes**, and [many more](#colored), compiled
  in, and your own from a folder.
- **Git** from a menu, with status, differences and history in tabs.
- **Go To Anything, find in files and a command palette.**
- **Every setting on one page**, and plain text files behind it.
- **One folder**, when it is a download: the program and all it keeps. Move it and
  it all moves.

Short for *murciélago* — a bat, in memory of my cat Murci.

## Install

| System | How |
| --- | --- |
| Arch Linux | [`pacman`](#arch-linux) |
| Fedora, Red Hat 10 | [`dnf`](#fedora-and-red-hat) |
| Ubuntu 22.04, Debian 12 | [`apt`](#ubuntu-and-debian) |
| macOS | [Homebrew](#homebrew) |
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

```sh
sudo curl --create-dirs -o /etc/apt/keyrings/murci.asc https://raw.githubusercontent.com/titoBouzout/murci/master/distribution/murci.asc
sudo curl -o /etc/apt/sources.list.d/murci.sources https://raw.githubusercontent.com/titoBouzout/murci/master/distribution/apt/murci.sources
sudo apt update && sudo apt install murci
```

### Homebrew

A Mac builds it from source, which takes some minutes:

```sh
brew install titobouzout/murci/murci
```

### Download

**[The newest version](https://github.com/titoBouzout/murci/releases/latest)**, for
Windows and Linux on x86-64. There is no installer: unpack it in a folder you can
write to and start `murci` in it.

- **To update**, unpack the new one over it. Your settings are kept. On Windows,
  close Murci first.
- **Windows warns** that it does not know who made it, since the builds are not
  signed: choose *More info*, then *Run anyway*.
- **To check it**, with `SHA256SUMS` from the same page beside it:
  `sha256sum -c --ignore-missing SHA256SUMS`.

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
- `Ctrl+Shift+O` (`⌘⇧O`) adds a folder to the sidebar, beside those already there.
- **Clone Tab** in the palette is one more view of the file you are in.
- **Settings…** in the palette, or `Ctrl+,` (`⌘,`), is a page with every setting
  on it.

From a shell:

```sh
murci src/main.rs:12:3    # a file, at a line and a column
murci folder              # a folder
git diff | murci -        # what comes through the pipe
murci --new-window file   # in a window of its own (-n)
murci --wait file         # returns once the file is closed (-w)
murci --version           # which one this is (-V)
```

The terminal is free at once: what the editor prints goes to `murci.log` in the user folder, unless it is sent
somewhere, as `murci . 2>&1 | cat` does.

`murci --wait` is what `$EDITOR` and git's `core.editor` want. It waits for files, not for folders.

### Programs it uses

Murci uses `git`, formatters and language servers you already have.

- **Language servers** it offers to install come with `npm`, `python3`, `curl`, or what their own language has (`cargo`, `dotnet`, `gem`, `go`, `rustup`),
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

## Languages

### With a language server

Murci uses the ones you have and offers to install most of the others. Where there
are several for a language, **Choose Language Servers** in the palette says which to
use, one or more of them. One that is not here goes in `lsp.json`, under `servers`.

<!-- servers -->

| Language | Servers, the first one preferred |
| --- | --- |
| Ada | `ada_language_server` |
| Apex | `apex-jorje-lsp` |
| Assembly, ARM Assembly | `asm-lsp` |
| Astro | `astro-ls` |
| AWK | `awk-language-server` |
| Bicep, Bicep Parameters | `bicep-langserver` |
| BitBake | `language-server-bitbake` |
| C, C++, Objective-C, Objective-C++ | `clangd`, `ccls` |
| C# | `csharp-ls`, `roslyn-language-server`, `omnisharp` |
| Clojure, ClojureScript | `clojure-lsp` |
| CMake | `neocmakelsp`, `cmake-language-server` |
| Crystal | `crystalline` |
| CSS, SCSS, Less | `vscode-css-language-server`, `some-sass-language-server` |
| CUE | `cue` |
| D | `serve-d` |
| Dart | `dart` |
| Devicetree | `devicetree-language-server`, `dts-lsp` |
| Dhall | `dhall-lsp-server` |
| Dockerfile | `docker-language-server`, `docker-langserver` |
| Elixir, EEx | `expert`, `elixir-ls` |
| Elm | `elm-language-server` |
| ERB | `herb-language-server` |
| Erlang | `elp` |
| F# | `fsautocomplete` |
| Fish | `fish-lsp` |
| Fortran, Fortran (Fixed Form) | `fortls` |
| GDScript | `godot` |
| Gherkin | `cucumber-language-server` |
| Gleam | `gleam` |
| GLSL | `glsl_analyzer` |
| Go | `gopls` |
| GraphQL | `graphql-lsp` |
| Graphviz | `dot-language-server` |
| Groovy | `groovy-language-server` |
| Handlebars | `ember-language-server` |
| Haskell, Cabal | `haskell-language-server-wrapper` |
| Haxe | `haxe-language-server` |
| Helm | `helm_ls` |
| HLSL | `shader-language-server` |
| HTML | `vscode-html-language-server`, `superhtml` |
| Idris | `idris2-lsp` |
| Java | `jdtls`, `java-language-server` |
| JavaScript, TypeScript, TSX | `typescript-language-server`, `tsc`, `vtsls`, `deno`, `flow` |
| JSON | `vscode-json-language-server` |
| Jsonnet | `jsonnet-language-server` |
| Julia | `julia`, `jetls` |
| Just | `just-lsp` |
| KDL | `kdl-lsp` |
| Kotlin | `kotlin-lsp`, `kotlin-language-server` |
| LaTeX, BibTeX | `texlab`, `digestif` |
| Lean | `lake` |
| Liquid | `shopify` |
| Lisp | `cl-lsp` |
| Lua | `lua-language-server`, `emmylua_ls` |
| Luau | `luau-lsp` |
| Markdown | `marksman`, `markdown-oxide` |
| MATLAB | `matlab-language-server` |
| MDX | `mdx-language-server` |
| nginx | `nginx-language-server` |
| Nim | `nimlangserver` |
| Nix | `nixd`, `nil` |
| Nushell | `nu` |
| OCaml | `ocamllsp` |
| Odin | `ols` |
| Perl | `perlnavigator`, `pls` |
| PHP | `intelephense`, `phpactor`, `devsense-php-ls` |
| Pkl | `pkl-lsp` |
| Pony | `pony-lsp` |
| PostgreSQL | `postgres-language-server` |
| PowerShell | `powershell-editor-services` |
| Prisma | `prisma-language-server` |
| Protocol Buffer | `buf`, `protols` |
| Puppet | `puppet-languageserver` |
| PureScript | `purescript-language-server` |
| Python | `pyright-langserver`, `basedpyright-langserver`, `ty`, `pyrefly`, `pylsp`, `jedi-language-server`, `zuban` |
| QML | `qmlls` |
| R | `R` |
| Racket | `racket` |
| Rego | `regal` |
| ReScript | `rescript-language-server` |
| reStructuredText | `esbonio` |
| Robot Framework | `robotcode` |
| Roc | `roc` |
| Rocq | `vsrocqtop`, `coq-lsp` |
| Ruby | `ruby-lsp`, `solargraph`, `srb`, `steep` |
| Rust | `rust-analyzer` |
| Scala | `metals` |
| Shell | `bash-language-server` |
| Slang | `slangd` |
| Slint | `slint-lsp` |
| Smithy | `smithy-language-server` |
| SML | `millet-ls` |
| Solidity | `nomicfoundation-solidity-language-server` |
| SQL | `sqls` |
| Starlark | `starpls`, `bazel-lsp` |
| Svelte | `svelteserver` |
| Swift | `sourcekit-lsp` |
| Teal | `teal-language-server` |
| Terraform | `terraform-ls`, `tofu-ls` |
| TOML | `tombi`, `taplo` |
| Twig | `twiggy-language-server` |
| Typst | `tinymist` |
| Vala | `vala-language-server` |
| Verilog, SystemVerilog | `verible-verilog-ls`, `slang-server`, `svls` |
| VHDL | `vhdl_ls` |
| VimL | `vim-language-server` |
| Vue | `vue-language-server` |
| WGSL | `wgsl-analyzer` |
| XML, DTD | `lemminx` |
| YAML | `yaml-language-server` |
| Zig | `zls` |

<!-- /servers -->

Linters, and what knows a framework, run beside those in the projects that are set up
for them:

<!-- linters -->

| Server | Beside that of |
| --- | --- |
| `vscode-eslint-language-server` | JavaScript, TypeScript, TSX, Vue, Svelte, Astro |
| `biome` | JavaScript, TypeScript, TSX, JSON, CSS, GraphQL, Vue, Svelte, Astro |
| `oxlint` | JavaScript, TypeScript, TSX, Vue, Svelte, Astro |
| `stylelint-language-server` | CSS, SCSS, Less, Sass, Vue, Svelte, Astro, HTML |
| `tailwindcss-language-server` | JavaScript, TSX, HTML, CSS, SCSS, Less, Vue, Svelte, Astro, MDX, Handlebars, Liquid, Blade, Twig, ERB, EEx, PHP |
| `ngserver` | HTML, TypeScript |
| `ruff` | Python |
| `rubocop` | Ruby |
| `golangci-lint-langserver` | Go |
| `ansible-language-server` | YAML |
| `rumdl` | Markdown, MDX |
| `ast-grep` | JavaScript, TypeScript, TSX, HTML, CSS, Python, Rust, Go, C, C++, Java, C#, Kotlin, Swift, Ruby, PHP, Lua, Shell, Scala, Elixir, Haskell |

<!-- /linters -->

And these run once you name them in `lsp.json`:

<!-- on request -->

| Server | What for |
| --- | --- |
| `emmet-language-server` | abbreviations of HTML and CSS; needs npm |
| `typos-lsp` | common typing mistakes in names and comments |
| `cspell-lsp` | spelling in code; needs npm |
| `harper-ls` | English grammar |
| `ltex-ls-plus` | LanguageTool for LaTeX and Markdown; a big download |
| `semgrep` | security rules; needs python3 |

<!-- /on request -->

### Colored

<!-- syntaxes -->

1C Enterprise, 2-Dimensional Array, 4D, ABAP CDS, ABNF, ActionScript 2.0, ACUCOBOL, Ada, Adobe Font Metrics, AIDL, Aiken, AL, Aleo, ALGOL, Alloy, AMPL, Answer Set Programming, Ant Build System, Antlers, Apache Conf, API Blueprint, APL, Apollo Guidance Computer, AppleScript, ARM Assembly, AsciiDoc (Asciidoctor), ASL, ASN.1, ASP, AspectJ, ATS, Authorized Keys, AutoHotkey, AutoIt, Avro IDL, AWK, AWS YAML Template, AzureDevops, B (Formal Method), Ballerina, BAML, Bash, BASIC, Batch File, BBCode, Befunge, Berry, BibTeX, BibTeX Style, Bicep, Bicepparam, Bikeshed, Bison, BitBake, Bitbucket Pipeline, Blueprint, Bluespec, Bluespec BH, Boo, Boogie, BQN, Brainfuck, BrighterScript, Browserslist, Bru, C, C#, C++, C-ObjDump, Cabal, Caddyfile, Cadence, CameLIGO, camlp4, Cangjie, CAP CDS, Carbon, CartoCSS, Cassandra Query Language, Ceylon, CFML, Chapel, Checksums, CIL, Cirru, Clarion, Clarity, Clean, Click, CLIPS, Clojure, ClojureScript, Cloud Firestore Security Rules, Clue, CMake, CMake C Header, CMake C++ Header, CMakeCache, COBOL, CoffeeScript, Comma Separated Values, Command Help, Common Workflow Language, CoNLL-U, CpuInfo, Creole, Crontab, Crystal, Csound, Csound Document, Csound Score, CSS, CSS (Blade), CSS (for Mermaid), CSS (Go), CSS (Liquid), CSS (PHP), CSS (Rails), CUE, cURL Config, Curry, Cypher, D, D2, Dafny, Dart, Daslang, DataWeave, Debian Package Control File, debsources, DenizenScript, Devicetree, Dhall, Diff, dir, dircolors, DM, DNS Zone, Dockerfile, Dockerfile (with bash), DotENV, Drone CI, DTD, Dune, EBNF, eC, ECL, Edge, EdgeQL, Elixir, Elm, Email, Erlang, F#, F*, Factor, Fancy, Fantom, FIGlet Font, Fish, FlatBuffers, Flix, Fluent, Fortran (Fixed Form), Fortran (Modern), Fortran Namelist, FreeBASIC, FreeMarker, fstab, Futhark, GDScript (Godot Engine), GEDCOM, Gemfile.lock, Gemini, Genero 4gl, Genero per, Genie, Gherkin, Git Attributes, Git Blame Ignore Revisions, Git Code Owners, Git Commit, Git Commit Message, Git Config, Git Diff, Git Ignore, Git Link, Git Log, Git Mailmap, Git Rebase Todo, Git Revision List, Github Actions, Gitlab CICD, Gleam, GLSL, Glyph Bitmap Distribution Format, Gno, gnuplot, Go, Go Checksums, Golo, Gomod, Gosum, Grace, Grammatical Framework, GraphQL, Graphviz (DOT), Groovy, group, GtkRC, HAML, Handlebars, Harbour, Haskell, Helm, Highlight non-printables, HLSL, HolyC, Hosts File, HTML, HTML (ASP), HTML (Astro), HTML (Blade), HTML (EEx), HTML (Erlang), HTML (Go), HTML (Jinja2), HTML (JSP), HTML (Liquid), HTML (Rails), HTML (Tcl), HTML (Twig), HTML+ECR, HTTP Request and Response, HXML, Hy, iCalendar, Idris, IGOR Pro, IL Assembly, Imba, ImHex Pattern Language, Inform 7, INI, Ink, Inno Setup, Ioke, Isabelle, Isabelle ROOT, J, Jai, JASS, Java, Java (Apex), Java Properties, Java Template Engine, JavaScript, JavaScript (Blade), JavaScript (Go), JavaScript (Liquid), JavaScript (PHP), JavaScript (Rails), jcl, Jest Snapshot, JFlex, Jinja2, Jison, Jison Lex, Jolie, JQ, JSON, JSON (Go), JSON (Liquid), JSON (PHP), JSON (Rails), jsonnet, JSX, Julia, Just, KakouneScript, KDL, KDL1, KDL2, KerboScript, KiCad Layout, KiCad Legacy Layout, Kickstart, Known Hosts, Kong, Kotlin, kvlang, Lambdapi, Langium, Lark, LaTeX, LaTeX Log, Lean 4, Less, LigoLANG, LilyPond, Linker Script, Lisp, Literate CoffeeScript, Literate Haskell, LiveCode Script, LiveScript, LLVM, Lobster, log, Logos, LOLCODE, LTspice Symbol, Lua, Luau, M3U, M4, Macaulay2, Makefile, Makefile (Bash), Makefile (Batch File), Makefile (Zsh), Mako, Man Page (groff/troff), Manpage, Markdown, Markdown (Astro), Markdown (Go), Markdown (Liquid), Marko, Mask, Mathematical Programming System, MATLAB, MAXScript, mcfunction, MDX, Mediawiki NG, MemInfo, Mermaid, Mermaid Flowchart, Mermaid Sequence Diagram, Meson, MeTTa, Microsoft Visual Studio Solution, MiniScript, Mint, mIRC Script, MLIR, Modelica, Modula-2, Modula-3, Mojo, Monkey, Monkey C, MoonBit, MoonScript, Motoko, Move, MQL4, MultiMarkdown, mupad, Muse, MySQL, nanorc, Nearley, NEON, nesC, NetLinx, NetLinx+ERB, Nextflow, nginx, Nim, Ninja, Nix, Noir, NSIS, Nunjucks, nushell, NWScript, Objective-C, Objective-C++, OCaml, OCamllex, OCamlyacc, Odin, OMNeT++ NED, ooc, Opa, Opal, OpenCOBOL, OpenQASM, OpenSCAD, OpenType Feature File, Option List, orgmode, OverPy, Ox, P4, Pact, Pan, Papyrus, Pascal, passwd, PDDL, PEG.js, Perl, PHP, Pic, Pike, Pipe Separated Values, Pkl, Plain Text, PlantUML, PogoScript, Polar, Portugol, PostCSS, PostgreSQL, PostScript, Power Query, PowerBuilder, PowerShell, Praat, Prisma, Private Key, Procfile, Promela, Propeller Spin, Protocol Buffer, Protocol Buffer (TEXT), Puppet, PureScript, Pyret, Python, Python traceback, Q#, QML, Quake, QuakeC, QuickBASIC, Quint, R, R Console, Racket, Rascal, RAScript, Razor C#, Rd (R Documentation), RDoc, ReasonLIGO, Record Jar, Red, Redirect Rules, Redscript, Rego, Regular Expression, Requirements.txt, ReScript, resolv, reStructuredText, REXX, Rich Text Format, Ring, Riot, Robot Framework, Roc, Rocq, RPGLE, RPM Spec, Ruby, Ruby (Rails), Ruby Slim, RUNOFF, Rust, Sail, Salt State (SLS), SAS, Sass, Scala, Scaml, SCSS, sed, SELinux Policy, Semi-Colon Separated Values, Separated Values, ShaderLab, ShellCheck Config, ShellSession, Shen, Simple File Verification, Singularity, Slang, Slash, Slice, Slint, Smithy, SML, SmPL, SMT, Solidity, Soong, SpiceDB Schema, Spline Font Database, SQF, SQL, SQL (Rails), SSH Config, SSHD Config, Stan, Starlark, Stata, STL, STON, Strace, Stylus, SubRip Text, SugarSS, SurrealQL, Svelte, Sway, Swift, syslog, SystemVerilog, T-SQL, Tab Separated Values, Talon, Tcl, Tea, Teal, Terraform, TeX, TeX (DocStrip), Texinfo, TextGrid, Textile, TI Program, TL-Verilog, TMDL, Todo.txt, Toit, Tolk, TOML, Tor Config, TSX, TXL, Type Language, TypeScript, Typst, ucode, Unit Test Report, Untyped Plutus Core, UrWeb, Vala, Valve Data Format, varlink, VCL, Velocity Template Language, Verilog, Verse, VHDL, Vim Snippet, VimHelp, VimL, Vue Component, Vyper, WAST (WebAssembly Text), Wavefront Material, Wavefront Object, WDL, WebIDL, WebVTT, Wget Config, WGSL, Whiley, Win32 Message File, WIT, Witcher Script, Wollok, World of Warcraft Addon Data, Wren, X Font Directory Index, X10, x86_64 Assembly, Xmake, XML, Xojo, XQuery, Xtend, YAML, YAML (Go), YARA, YASnippet, Yul, Zeek, ZenScript, Zig, Zmodel, Zsh.

<!-- /syntaxes -->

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
| `MURCI_DOWNLOADS` | the language servers `make downloads` installs and greets, by name; otherwise all this machine can install, but for the biggest |
| `MURCI_IPC_DIR` | where the socket that hands a launch to a running editor lives; otherwise `run/` beside the binary, or a folder of the login session where that path is too long for a socket |
| `MURCI_SYNTAXES_FETCH` | ask upstream for the syntax definitions while building: `1` for all, or `sublime`, `bat` or `sources` for those of one — `make syntaxes` sets it; a build without it uses the committed ones |
| `MURCI_SYNTAXES_SOURCE` | where `build.rs` fetches Sublime's definitions from |
| `MURCI_CORPUS` | narrow a conformance run to one folder — `make corpus LANG=Java` sets it |
| `MURCI_CONFORMANCE` | narrow a conformance run to the files whose path contains this |
| `MURCI_BENCH_FILES` | the files `make bench-memory` and `make bench-open` open, separated by commas; otherwise one of the editor's own sources |
| `MURCI_WINDOWS_SSH` | what `ssh` is given to reach the Windows machine `make desktop-windows` checks on, as an administrator who is also logged into its desktop, and whom Windows lets through unasked while it runs; otherwise nothing is run |
| `MURCI_REGEN` | rewrite the shipped templates from the `DOCS` tables instead of asserting they match, and the lists of servers here and on the website: `MURCI_REGEN=1 cargo test`; the list of syntaxes takes `MURCI_REGEN=1 cargo test syntaxes_listed -- --ignored` |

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
