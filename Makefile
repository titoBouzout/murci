# Build and install text-editor.
#
#   make                 release build
#   make run             build and run against this folder
#   make syntaxes        re-fetch Sublime's syntax definitions, then rebuild
#   make bench           what a line of colouring costs, in microseconds
#   make clipboard       the clipboard tests (they take the clipboard: see below)
#   make install         install into INSTALL_DIR (no sudo)
#   make install INSTALL_DIR=/media/stick/text-editor
#   make uninstall
#
# The editor is portable: an install is *one folder* holding the binary, and
# the editor keeps everything else it owns — `user/`, `servers/`, `run/` —
# inside that same folder. Moving the folder moves the editor, settings,
# sessions and language servers with it; deleting it leaves nothing behind.
#
# So there is no PREFIX and no bin/share split. INSTALL_DIR is the whole of it.
# `local.mk` — untracked — is where a machine names its own; without one this
# defaults to a folder under ~/.local/opt.
-include local.mk

INSTALL_DIR ?= $(HOME)/.local/opt/text-editor

# The desktop entry is the one thing that cannot be portable: a launcher only
# looks where XDG says. It is a single file naming the binary and the icon by
# absolute path, so it is a pointer into the install rather than a copy of it.
XDG_DATA   ?= $(HOME)/.local/share
APPDIR     := $(XDG_DATA)/applications

CARGO       ?= cargo
BIN         := text-editor
TARGET      := target/release/$(BIN)

.PHONY: all build run check bench clipboard syntax-tests syntax-if-touched corpus clean install install-bin install-desktop uninstall icons syntaxes oracle

all: build

build:
	$(CARGO) build --release

run: build
	$(TARGET) .

# Clippy alone, because clippy *is* a build: it type-checks and lints every
# target — the binary, the tests, the build script. Running `cargo build` first
# compiled the whole crate a second time under a different fingerprint, for a
# debug binary nobody runs (the editor the user runs is the release build
# `make install` puts in place), and doubled what a check costs in time and in
# memory.
#
# Its diagnostics go to stderr, so they are no longer thrown away: a warning is
# the thing this target exists to show (workflow rule 4).
check:
	$(CARGO) clippy --all-targets
	@$(MAKE) --no-print-directory syntax-if-touched

# Cut, copy and paste against the *real* clipboard: what a file manager puts
# there, what the sidebar puts there, and what each means to a paste. Marked
# `#[ignore]` so `cargo test` and `make check` never touch the clipboard —
# these take it over while they run, and put back only what was text.
#
# Run them when you have changed anything about the clipboard, and after
# re-patching `vendor/egui-winit` (workflow rule 5), which is the thing whose
# loss they would otherwise hide.
clipboard:
	$(CARGO) test -- --ignored --test-threads=1 through_the_real_clipboard

# Ask upstream what it has now.
#
# `build.rs` compiles Sublime's own syntax definitions into the binary, along
# with the third-party ones `bat` curates for the languages Sublime ships none
# of, and caches both downloads in `.syntaxes/`, each keyed by the commit it
# came from — which is why there are two stamps to remove here. Cargo
# re-runs a build script only when something it named changes, so an ordinary
# build never goes near the network — and never notices that upstream moved.
# Removing the stamp is what says "look again": the next build checks, fetches
# if the commit is new, and reports what it made of it.
#
# The definitions are also the user's to refresh without a rebuild, from
# Code -> Update Sublime Syntaxes... — that writes them into `user/syntaxes/`,
# where they are read at startup instead of compiled in.
syntaxes:
	rm -f .syntaxes/stamp .syntaxes/extra-stamp
	$(CARGO) build --release

# What a line of colouring costs. Release, because a debug build measures the
# absence of optimisation; `#[ignore]`d and named, because a number that moves
# with the machine has no business failing `cargo test`.
bench:
	$(CARGO) test --release -- --ignored --nocapture what_a_line_costs

# Upstream's own test corpus: 8 MB of sample code in a couple of hundred
# languages, with the scopes each line should come out with written in its
# comments. Two questions, one after the other — what this editor colours the
# way Sublime says it should, and whether the parser and the prefilter ever
# disagree about a search that was skipped.
#
# One in release and one in debug, and the split is the whole point. The
# prefilter's self-check is a `debug_assert`, so the question "do the parser
# and the prefilter ever disagree" can only be asked of a debug build — and
# asking it costs every skipped search a run through the engine anyway, which
# is what it is *for*. The first question is about scopes and needs none of
# that, so it runs at full speed: half a minute against the best part of
# twenty, on the same corpus.
#
# (It was two debug runs until the parser came from upstream's master, which
# does materially more work per line. `make conformance` went past half an
# hour, and a check nobody will wait for is a check nobody runs.)
#
# `#[ignore]`d and named, because neither belongs in every `cargo test`.
# The syntax tests, on demand.
#
# Every test that loads the compiled syntax set is `#[ignore]`d: loading it is
# a few megabytes of `bincode` and there are two dozen such tests. Measured,
# that is `cargo test` 16.6s -> 11.7s, and this target ~22s on its own — a
# third off the run somebody working on the tab bar waits for, not the
# order-of-magnitude it might look like. The rule is worth it anyway for the
# second reason: it is a *named* thing to run when you are working on syntax,
# and `make check` runs it for you then.
#
# The rule is the whole point — *does the test load the set?* — because it is
# the question a person can answer without measuring anything.
#
# `make check` runs this automatically when the working tree has touched
# anything under SYNTAX_SOURCES, so working on syntax runs the syntax tests
# without anybody having to remember. Run it by hand for the same reason you
# would run `cargo test`.
#
# The five skipped by name are the ones with a target of their own: two read
# upstream's 8 MB corpus (`make conformance`), two are benchmarks
# (`make bench`), and the last takes the user's clipboard (`make clipboard`).
syntax-tests:
	$(CARGO) test -- --ignored \
	  --skip upstreams_own_tests --skip the_parser_agrees \
	  --skip what_a_line_costs --skip how_long_does \
	  --skip through_the_real_clipboard

# Whatever the syntax tests are about. A change under any of these is a change
# the syntax tests have an opinion on; a change anywhere else is not.
SYNTAX_SOURCES = build.rs src/syntax src/workers/highlight.rs src/user/syntax_colors.rs vendor/syntect

# Run them if — and only if — the working tree has touched them. One `git
# status` against the paths above, which costs nothing and fires exactly while
# somebody is working on syntax.
syntax-if-touched:
	@if [ -n "$$(git status --porcelain -- $(SYNTAX_SOURCES) 2>/dev/null)" ]; then \
	  echo "--- syntax sources are modified: running the syntax tests"; \
	  $(MAKE) --no-print-directory syntax-tests; \
	else \
	  echo "--- syntax sources untouched: skipping the syntax tests (\`make syntax-tests\` runs them)"; \
	fi

# How long the whole corpus may take before something is wrong with it.
#
# It is a *budget*, not a timeout to tune upwards. The corpus is 241 files and
# 155,000 lines; on a release build that is under a minute, and the run that
# went past half an hour was a parser pathology, not a slow machine. When this
# fires, the rule is in CLAUDE.md: kill it, find out what is wrong, and do not
# run the corpus again until you know.
#
# It runs whole: 37 s for the scopes and 87 s for the prefilter check, with
# nothing left out. The one file that used to be past 280 s was timed again and
# is not (`vendor/syntect/FORK.md`, Java's item in the plan) — which is the
# reason to time rather than to believe a note.
CORPUS_BUDGET ?= 300

conformance:
	timeout $(CORPUS_BUDGET) $(CARGO) test --release -- --ignored --nocapture upstreams_own_tests_say_what_this_colours \
	  || { echo "*** corpus exceeded $(CORPUS_BUDGET)s — see 'the corpus has a budget' in CLAUDE.md"; exit 1; }
	timeout $(CORPUS_BUDGET) $(CARGO) test -- --ignored --nocapture the_parser_agrees_with_the_engine \
	  || { echo "*** prefilter check exceeded $(CORPUS_BUDGET)s — see 'the corpus has a budget' in CLAUDE.md"; exit 1; }

# One language of the corpus, with a budget of its own: `make corpus LANG=Java`.
#
# Always through `cargo test`, never by reaching into `target/`. The release
# directory holds the *editor* binary next to the test harnesses, they are
# named alike, and picking the newest by hand gets you the editor — which
# ignores the arguments, never exits, and looks exactly like the parser
# hanging. That mistake cost three separate measurements.
LANG ?=
CORPUS_TEST = syntax::sublime::fork_tests::upstreams_own_tests_say_what_this_colours_correctly
corpus:
	@test -n "$(LANG)" || { echo "usage: make corpus LANG=Markdown"; exit 2; }
	TEXTEDITOR_CORPUS="$(LANG)" timeout $(CORPUS_BUDGET) \
	  $(CARGO) test --release -- --ignored --nocapture --exact $(CORPUS_TEST) \
	  || echo "*** $(LANG) exceeded $(CORPUS_BUDGET)s, or failed the >150-files assertion a single language cannot meet"

clean:
	$(CARGO) clean

# The icon font, from the set it comes from. Compiled into the binary, so
# refreshing it is a build-time job and not something the editor can do to
# itself: it says whether the file moved, and a change is a commit like any
# other. Material Symbols — the set Google develops and the set the catalogue
# shows, so a name looked up there is the glyph that lands in the window.
#
# Fetched from Google Fonts rather than from the icons repository, because the
# repository ships only the variable font: fifteen megabytes of axes to say
# what one static instance says, and the renderer here draws the default
# master anyway. `ICON_FONT_CSS` asks for that instance (24pt, weight 400,
# filled, no grade) and the stylesheet names the file, which carries a version
# in its path and so cannot be hardcoded.
#
# The codepoints are Symbols' own and live in `src/ui/icon.rs`; a test there
# asks this font whether it has each of them, so a number from the wrong table
# fails `make check` rather than drawing an unrelated picture.
ICON_FONT ?= assets/fonts/MaterialSymbolsOutlined-Filled.ttf
ICON_FONT_CSS ?= https://fonts.googleapis.com/css2?family=Material+Symbols+Outlined:opsz,wght,FILL,GRAD@24,400,1,0

icons:
	@url=$$(curl -fsSL -H 'User-Agent: Mozilla/4.0' '$(ICON_FONT_CSS)' | grep -o 'https://[^)]*\.ttf'); \
	  test -n "$$url" || { echo "icon font: no .ttf in the stylesheet"; exit 1; }; \
	  curl -fsSL -o $(ICON_FONT).new "$$url"
	@if cmp -s $(ICON_FONT).new $(ICON_FONT); then \
	  rm -f $(ICON_FONT).new; \
	  echo "icon font: already up to date"; \
	else \
	  mv $(ICON_FONT).new $(ICON_FONT); \
	  echo "icon font: updated — rebuild and commit $(ICON_FONT)"; \
	fi

install: install-bin install-desktop
	@echo "installed $(BIN) to $(INSTALL_DIR)"

install-bin: build
	install -d $(INSTALL_DIR)
	install -m 755 $(TARGET) $(INSTALL_DIR)/$(BIN)
	install -m 644 assets/desktop/text-editor.svg $(INSTALL_DIR)/$(BIN).svg

# Desktop integration is Linux/BSD only; skip it silently elsewhere.
install-desktop:
	@if [ "$$(uname -s)" = "Linux" ]; then \
	  install -d $(APPDIR); \
	  sed -e 's|@BIN@|$(INSTALL_DIR)/$(BIN)|' \
	      -e 's|^Icon=.*|Icon=$(INSTALL_DIR)/$(BIN).svg|' \
	    assets/desktop/text-editor.desktop > $(APPDIR)/$(BIN).desktop; \
	  update-desktop-database $(APPDIR) 2>/dev/null || true; \
	fi

# Only the entry outside the install folder. The folder itself is the install,
# and removing it is `rm -r` on one directory — which is also how you take the
# settings and the language servers with you, so it is not ours to guess at.
uninstall:
	rm -f $(APPDIR)/$(BIN).desktop
	@update-desktop-database $(APPDIR) 2>/dev/null || true
	@echo "removed the desktop entry; the install itself is $(INSTALL_DIR)"

# Sublime Text is the only oracle for what a syntax definition is *supposed* to
# produce: its documentation covers each feature of the format and never the
# cross-product, so every question about interaction order has to be asked of
# the application. `tools/sublime-oracle/` is the probe that asks; this copies it
# where ST will load it.
#
# ST notices a plugin file when it is written and runs `plugin_loaded()`, so
# this target *is* the run: the reports land in /tmp/text-editor-oracle/ a
# moment later, as JSON, and nothing appears on screen (the views the probe
# needs are unlisted output panels). Re-run it from ST's console with
# `sublime.active_window().run_command("text_editor_oracle")`.
#
# It goes in a package folder of its own, directly under `Packages/`, because ST
# imports plugins from a package's *top level* only — a `.py` in a subfolder of
# `Packages/User/` is never loaded, which is worth knowing once rather than
# twice. The folder is named after this project and holds nothing else, so
# removing the probe is `rm -r` on it. Nothing else under Packages is touched,
# and `Packages/User/` in particular is the user's own and is not written to.
ORACLE_DIR ?= $(HOME)/.config/sublime-text/Packages/text-editor-oracle

oracle:
	@if [ ! -d "$(dir $(ORACLE_DIR))" ]; then \
	  echo "no Sublime Text packages folder at $(dir $(ORACLE_DIR))"; exit 1; \
	fi
	install -d $(ORACLE_DIR)
	install -m 644 tools/sublime-oracle/*.py $(ORACLE_DIR)/
	@# The probes are a syntax definition and the test files that exercise the
	@# assertion format against it. They have to be package resources for
	@# `run_syntax_test` to reach them, so they live beside the plugin.
	install -m 644 tools/sublime-oracle/probes/*.* $(ORACLE_DIR)/
	@# `probes/reference/` is the reference audit's own corpus: one definition
	@# per documented rule and the manifest that says what to open and where to
	@# read. The Rust test reads the same files, so what ST is asked and what
	@# this parser is asked are the same bytes.
	install -d $(ORACLE_DIR)/reference
	install -m 644 tools/sublime-oracle/probes/reference/* $(ORACLE_DIR)/reference/
	@# `probes/residue/` is upstream's own test files at the revision their
	@# `testdata` is pinned to, copied byte for byte, so that ST can be asked
	@# what *it* makes of the assertions this fork still fails there.
	install -d $(ORACLE_DIR)/residue
	install -m 644 tools/sublime-oracle/probes/residue/* $(ORACLE_DIR)/residue/
	@# ST reloads a plugin when it sees the file change, and `install` replacing
	@# it is not a change it notices — a touch afterwards is, and without this
	@# the reports are the previous run's.
	@# The deployed copy sits under ST's `Packages/`, nowhere near this
	@# checkout, and ST is already running so it inherits nothing from this
	@# shell. This is the only moment either path is known at once, so where
	@# the corpus is gets written down here rather than guessed there.
	printf '%s\n' "$(CURDIR)/.syntaxes/Tests" > $(ORACLE_DIR)/corpus.txt
	touch $(ORACLE_DIR)/*.py
	@echo "installed the probe to $(ORACLE_DIR)"
	@echo "reports appear in /tmp/text-editor-oracle/ once ST reloads it"
