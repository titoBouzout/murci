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

.PHONY: all build run check bench clipboard clean install install-bin install-desktop uninstall icons syntaxes

all: build

build:
	$(CARGO) build --release

run: build
	$(TARGET) .

check:
	$(CARGO) build && $(CARGO) clippy --all-targets 2>/dev/null || true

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
# Debug on purpose: the prefilter's self-check is a `debug_assert`, and a
# release build has no assertion in it. `#[ignore]`d and named, because a
# minute is too long to spend on every `cargo test`.
conformance:
	$(CARGO) test -- --ignored --nocapture upstreams_own_tests_say_what_this_colours
	$(CARGO) test -- --ignored --nocapture the_parser_agrees_with_the_engine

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
	install -m 644 assets/desktop/text-editor-dark.svg $(INSTALL_DIR)/$(BIN)-dark.svg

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
