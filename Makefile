# Build and install murci.
#
#   make help      every command, what it costs, and which of them block.
#
# `make help` is the catalogue and it is generated from this file, so there is
# one list and it cannot go stale: a target is documented by the `##` comment
# on its own line, and `#>` starts a section. Nothing else — not the README,
# not AGENTS.md — repeats that list; both point here.
#
# **Everything here is non-interactive and bounded.** No target prompts, and
# every one that could run long goes through `tools/budget.sh`, so a hang stops
# with a message instead of holding the terminal — which matters most for
# whoever is *not* watching it: a script, a CI job, an agent. The one target
# that deliberately does not return is `run`, and it refuses to start unless
# its output is a terminal (`make run FORCE=1` overrides).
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

INSTALL_DIR ?= $(HOME)/.local/opt/murci

# The desktop entry is the one thing that cannot be portable: a launcher only
# looks where XDG says. It is a single file naming the binary and the icon by
# absolute path, so it is a pointer into the install rather than a copy of it.
XDG_DATA   ?= $(HOME)/.local/share
APPDIR     := $(XDG_DATA)/applications

CARGO       ?= cargo
BIN         := murci
TARGET      := target/release/$(BIN)

# What each of these may take before something is wrong with it. Generous —
# a cold release build of 470 crates is minutes, and the corpus has its own
# budget below with its own reasons. They exist so that nothing runs forever,
# not to make anything fast; raising one is what you do *after* finding out why
# it fired, never instead.
BUDGET           := tools/budget.sh
BUILD_BUDGET     ?= 1800
CHECK_BUDGET     ?= 1200
TEST_BUDGET      ?= 600
SYNTAX_BUDGET    ?= 600
BENCH_BUDGET     ?= 900
CLIPBOARD_BUDGET ?= 300
DESKTOP_BUDGET   ?= 1500

.PHONY: help all build run check test desktop-windows desktop-linux x11 administrator app mac downloads dialogs desktop-mac bench bench-frame bench-linked bench-edits bench-open bench-memory bench-search bench-check profile syntect-drift clipboard syntax-tests syntax-if-touched conformance corpus clean install install-bin install-desktop licences uninstall icons emoji syntaxes oracle release

# The catalogue. Read out of this file, so a target that is not documented here
# is a target that does not appear — which is the pressure that keeps it right.
help: ## this list
	@echo "murci — make targets. Everything is bounded; [blocks] does not return."
	@echo ""
	@awk -F'##' '\
	  /^#> / { sub(/^#> /, ""); printf "\n%s\n", $$0; next } \
	  /^[a-z][a-z0-9-]*:.*##/ { split($$1, t, ":"); printf "  make %-16s %s\n", t[1], $$2 }' $(MAKEFILE_LIST)
	@echo ""
	@echo "Budgets (seconds), override on the command line:"
	@echo "  BUILD_BUDGET=$(BUILD_BUDGET)  CHECK_BUDGET=$(CHECK_BUDGET)  TEST_BUDGET=$(TEST_BUDGET)  SYNTAX_BUDGET=$(SYNTAX_BUDGET)"
	@echo "  BENCH_BUDGET=$(BENCH_BUDGET)  CLIPBOARD_BUDGET=$(CLIPBOARD_BUDGET)  DESKTOP_BUDGET=$(DESKTOP_BUDGET)  CORPUS_BUDGET=$(CORPUS_BUDGET)"
	@echo ""
	@echo "INSTALL_DIR=$(INSTALL_DIR)  (name your own in local.mk)"

#> Building

all: build ## the default: what a bare `make` does — the release build

build: ## release build -> target/release/murci (~4 min cold, seconds warm)
	$(BUDGET) $(BUILD_BUDGET) "build" $(CARGO) build --release

# The one target that does not return: it opens a window and runs until the
# window closes. That is fine when a person asked for it and is looking at the
# screen, and it is a hung shell when anything else runs it — so it declines
# unless stdout is a terminal. `FORCE=1` says you meant it anyway.
run: ## [blocks] build, then open this folder in the editor
	@if [ ! -t 1 ] && [ -z "$(FORCE)" ]; then \
	  echo "make run opens a window and does not return, and this is not a terminal."; \
	  echo "Use 'make check' to verify a change, or 'make run FORCE=1' to insist."; \
	  exit 2; \
	fi
	@$(MAKE) --no-print-directory build
	$(TARGET) . 2>&1 | cat

# Clippy alone, because clippy *is* a build: it type-checks and lints every
# target — the binary, the tests, the build script. Running `cargo build` first
# compiled the whole crate a second time under a different fingerprint, for a
# debug binary nobody runs (the editor the user runs is the release build
# `make install` puts in place), and doubled what a check costs in time and in
# memory.
#
# Its diagnostics go to stderr, so they are no longer thrown away: a warning is
# the thing this target exists to show (the workflow in AGENTS.md).
#> Checking

# The gate (the workflow in AGENTS.md), and it has to be the whole of one. Clippy alone
# type-checks the tests without running any of them, so the self-checks that
# enforce this project's rules — every setting on the settings page, every
# target on this list, every `MURCI_*` in the README, the three vendored
# patches still patched — all sat outside the one command anybody is told to
# run. They run here now.
check: ## clippy, then the tests, and the syntax tests if you touched them
	$(BUDGET) $(CHECK_BUDGET) "check" $(CARGO) clippy --all-targets
	@$(MAKE) --no-print-directory test
	@$(MAKE) --no-print-directory syntax-if-touched

# The ordinary run: everything that does not load the compiled syntax set.
# Here so that the catalogue is the whole list — `cargo test` by hand is the
# same thing without the budget.
test: ## the ordinary test run, no syntax set, no clipboard
	$(BUDGET) $(TEST_BUDGET) "test" $(CARGO) test

# Cut, copy and paste against the *real* clipboard: what a file manager puts
# there, what the sidebar puts there, and what each means to a paste. Marked
# `#[ignore]` so `cargo test` and `make check` never touch the clipboard —
# these take it over while they run, and put back only what was text.
#
# Run them when you have changed anything about the clipboard, and after
# re-patching `vendor/egui-winit` (the workflow in AGENTS.md), which is the thing whose
# loss they would otherwise hide.
clipboard: ## the clipboard tests — they take the clipboard while they run
	$(BUDGET) $(CLIPBOARD_BUDGET) "clipboard" $(CARGO) test -- --ignored --test-threads=1 through_the_real_clipboard

# The only one that needs a person: the system asks for a password, once. Run it
# when saving as administrator changed. No other target may prompt for anything.
administrator: ## saving as administrator, for real — asks for your password
	$(BUDGET) $(BUILD_BUDGET) "build" $(CARGO) build
	$(BUDGET) $(CLIPBOARD_BUDGET) "administrator" $(CARGO) test -- --ignored a_real_administrator

# What Finder needs to open files with it: a program alone is offered for none.
APP = target/Murci.app
app: build ## Murci.app, for a Mac's Finder and Dock
	rm -rf $(APP)
	install -d $(APP)/Contents/MacOS $(APP)/Contents/Resources
	install -m 755 $(TARGET) $(APP)/Contents/MacOS/$(BIN)
	install -m 644 assets/desktop/murci.icns $(APP)/Contents/Resources/murci.icns
	sed "s|@VERSION@|$$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)|" assets/desktop/Info.plist > $(APP)/Contents/Info.plist
	@if [ "$$(uname -s)" = "Darwin" ]; then codesign --force --sign - $(APP); fi

# Drawn by the tests, into memory: no window, no screen, nobody's mouse. Two
# servers are asked for real, LanguageTool being the one Murci installed. The
# rest are told to be none, so that the status line offers nothing.
film: ## the film and the pictures of the website — needs ffmpeg, rust-analyzer and LanguageTool; ONLY=grammar narrows it
	MURCI_SERVERS_DIR="$(INSTALL_DIR)/servers" MURCI_LSP_RUST=rust-analyzer MURCI_LSP_TYPESCRIPT= MURCI_LSP_MARKDOWN= \
	  $(BUDGET) $(BENCH_BUDGET) "film" $(CARGO) test -- --ignored --nocapture film_the

dialogs: ## on a Mac, the message there is when no window can open — opens one, and answers it
	$(BUDGET) $(CLIPBOARD_BUDGET) "dialogs" $(CARGO) test -- --ignored --test-threads=1 what_kept_a_window

desktop-mac: ## Murci on a Mac's desktop, only on GitHub's — ONLY=drag narrows it, or ONLY="drag|drop"; after `make install app`
	@$(BUDGET) $(DESKTOP_BUDGET) "desktop-mac" tools/desktop-mac/run.sh "$(INSTALL_DIR)/$(BIN)" "$(CURDIR)/$(APP)" "$(ONLY)"

# Disks of other kinds are made and mounted out of sight, and what is deleted is
# looked for in the Trash and taken out of it again.
mac: ## what only a Mac has: its Trash, and disks of other kinds
	$(BUDGET) $(CLIPBOARD_BUDGET) "mac" $(CARGO) test -- --ignored --test-threads=1 --nocapture on_a_mac
	env -u LANG -u LC_ALL -u LC_CTYPE $(BUDGET) $(CLIPBOARD_BUDGET) "mac" $(CARGO) test -- a_program_is_told_that

# Every test that downloads something big. For CI, and by hand only when what it
# covers has changed: `install` and `check` never need it. In a folder of its own.
DOWNLOADS = what_is_installed_answers languagetool_for_real a_real_update
downloads: ## the tests that download servers and LanguageTool (~300 MB) — never needed to install
	at=$$(mktemp -d) && MURCI_SERVERS_DIR=$$at $(BUDGET) $(TEST_BUDGET) "downloads" $(CARGO) test -- --ignored --nocapture $(DOWNLOADS); \
	  ended=$$?; rm -rf "$$at"; exit $$ended

# Asked of the X server there is, with a window that is never shown.
x11: ## the virtual desktops as X11 has them — needs an X server, draws nothing
	$(BUDGET) $(CLIPBOARD_BUDGET) "x11" $(CARGO) test -- --ignored desktops::x11

# What no test in the process can see: a real window with Explorer beside it, on
# another machine, whose mouse, keyboard and clipboard it takes. Nothing else
# runs it. Run it before a release, and when `winit`, `egui` or `trash` moved.
# `tools/desktop-windows/checks.ps1` is the list; ONLY= is part of a name.
desktop-windows: ## Murci on a Windows desktop, over SSH — ONLY=drag narrows it; needs MURCI_WINDOWS_SSH
	@MURCI_WINDOWS_SSH='$(MURCI_WINDOWS_SSH)' $(BUDGET) $(DESKTOP_BUDGET) "desktop-windows" tools/desktop-windows/run.sh "$(ONLY)"

# On a screen of KWin's that nobody sees, whose keys and clicks nothing else gets. Run
# it when windows, their places, keys or a launch changed, and when `winit` moved.
# `tools/desktop-linux/checks.py` is the list; ONLY= is part of a name.
desktop-linux: ## Murci's windows on a hidden screen — ONLY=screen narrows it; needs kwin_wayland, Xwayland and kscreen-doctor
	$(BUDGET) $(BUILD_BUDGET) "build" $(CARGO) build
	@$(BUDGET) $(DESKTOP_BUDGET) "desktop-linux" python3 tools/desktop-linux/checks.py target/debug/$(BIN) "$(ONLY)"

# Ask upstream what it has now.
#
# `build.rs` compiles Sublime's own syntax definitions into the binary, along
# with the third-party ones `bat` curates for the languages Sublime ships none
# of, and caches both downloads in `.syntaxes/`, each keyed by the commit it
# came from. Cargo re-runs a build script only when something it named changes,
# so an ordinary build never goes near the network — and never notices that
# upstream moved. A script newer than its last run is what says "look again":
# the next build checks, fetches if the commit is new, and reports what it made
# of it. The stamps stay until then: they are what a failed look goes on with.
#
# The definitions are also the user's to refresh without a rebuild, from
# Code -> Update Sublime Syntaxes... — that writes them into `user/syntaxes/`,
# where they are read at startup instead of compiled in.
#> Syntax

syntaxes: ## re-fetch Sublime's definitions, then rebuild
	touch build.rs
	$(BUDGET) $(BUILD_BUDGET) "syntaxes" env MURCI_SYNTAXES_FETCH=1 $(CARGO) build --release

# What a line of colouring costs. Release, because a debug build measures the
# absence of optimisation; `#[ignore]`d and named, because a number that moves
# with the machine has no business failing `cargo test`.
bench: ## what a line of colouring costs, in microseconds
	$(BUDGET) $(BENCH_BUDGET) "bench" $(CARGO) test --release -- --ignored --nocapture what_a_line_costs

# What a frame of the editor costs on the UI thread, idle, scrolling and typing.
bench-frame: ## what a frame of the editor costs, in microseconds
	$(BUDGET) $(BENCH_BUDGET) "bench-frame" env $(BENCH_ENV) $(CARGO) test --release -- --ignored --nocapture what_a_frame_costs

# rust-analyzer started on the file measured would be measured with it.
BENCH_ENV := MURCI_LSP_RUST=

bench-linked: ## what find results cost while their files and they are edited
	$(BUDGET) $(BENCH_BUDGET) "bench-linked" env $(BENCH_ENV) $(CARGO) test --release -- --ignored --nocapture what_linked_results_cost

bench-edits: ## what many edits in one go cost, against one at a time
	$(BUDGET) $(BENCH_BUDGET) "bench-edits" $(CARGO) test --release -- --ignored --nocapture state::costs::edits

bench-open: ## what a file costs from being asked for to being closed (Linux)
	$(BUDGET) $(BENCH_BUDGET) "bench-open" env $(BENCH_ENV) $(CARGO) test --release -- --ignored --nocapture what_opening_a_file_costs

# The profile with symbols, since what holds a large block is named by its
# backtrace; the feature puts the counting allocator in, which slows any run.
bench-memory: ## what the editor holds in memory, by phase and thread (Linux)
	$(BUDGET) $(BUILD_BUDGET) "bench-memory" env $(BENCH_ENV) $(CARGO) test --profile profiling --features count-memory -- --ignored --nocapture what_memory_is_held

# Where that time goes: the same test, sampled by `perf`, with the report
# written beside the samples. PROFILE names another test to sample instead.
# Only the test binary is recorded, named by cargo itself rather than guessed:
# cargo's own work would otherwise be a fifth of the samples. User space
# only, since `perf_event_paranoid` 2 refuses kernel samples.
bench-search: ## what looking through a project costs, in milliseconds
	$(BUDGET) $(BENCH_BUDGET) "bench-search" $(CARGO) test --release -- --ignored --nocapture what_a_search_costs

bench-check: ## what looking at the folders on screen costs, as Windows has it
	$(BUDGET) $(BENCH_BUDGET) "bench-check" $(CARGO) test --release -- --ignored --nocapture what_a_check_costs

PROFILE ?= what_a_line_costs
# Frame pointers, because perf's DWARF unwinding stops at libc here and never
# says which of our code called the allocator or `memmove`.
PROFILE_FLAGS := RUSTFLAGS="-C force-frame-pointers=yes"
profile: ## where a line of colouring goes, sampled with perf (PROFILE=test)
	$(BUDGET) $(BUILD_BUDGET) "profile build" env $(PROFILE_FLAGS) $(CARGO) test --profile profiling --no-run
	bin=$$(env $(PROFILE_FLAGS) $(CARGO) test --profile profiling --no-run --message-format=json 2>/dev/null \
	  | python3 -c 'import json,sys; print(next(m["executable"] for m in map(json.loads, sys.stdin) if m.get("executable") and m["target"]["kind"] == ["bin"]))') && \
	$(BUDGET) $(BENCH_BUDGET) "profile" perf record -e cycles:u --user-callchains -F 20000 \
	  --call-graph fp -o target/profiling/perf.data -- "$$bin" --ignored --nocapture $(PROFILE)
	perf report -i target/profiling/perf.data --children --inline --stdio --sort symbol -g none \
	  --percent-limit 0.5 > target/profiling/report.txt
	@echo "report: target/profiling/report.txt"

# vendor/syntect and the upstream clone are one code in two places. The clone
# is a machine's business: name it as SYNTECT_UPSTREAM in local.mk.
syntect-drift: ## what code differs between vendor/syntect and the upstream clone (REF=commit)
	@test -n "$(SYNTECT_UPSTREAM)" || { echo "name the upstream clone as SYNTECT_UPSTREAM in local.mk"; exit 2; }
	@tools/syntect-drift.sh "$(SYNTECT_UPSTREAM)" $(REF)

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
# The ones skipped by name have a target of their own: the two reading
# upstream's 8 MB corpus (`make conformance`), the benchmarks (`make bench` and
# the `bench-*`), and the one taking the user's clipboard (`make clipboard`).
# `SYNTAX_ALSO_SKIP` is for a machine without what a test asks of it: CI has no
# LanguageTool server and no systemd session.
syntax-tests: ## the tests that load the compiled syntax set
	$(BUDGET) $(SYNTAX_BUDGET) "syntax-tests" $(CARGO) test -- --ignored \
	  --skip upstreams_own_tests --skip the_parser_agrees \
	  --skip what_a_line_costs --skip state::costs:: --skip state::film:: --skip what_a_search_costs --skip what_a_check_costs --skip how_long_does \
	  --skip through_the_real_clipboard --skip desktops::x11 --skip a_real_administrator --skip what_kept_a_window --skip on_a_mac $(addprefix --skip ,$(DOWNLOADS)) $(SYNTAX_ALSO_SKIP)

# Whatever the syntax tests are about. A change under any of these is a change
# the syntax tests have an opinion on; a change anywhere else is not.
SYNTAX_SOURCES = build.rs src/syntax src/workers/highlight.rs src/user/color_scheme.rs src/user/color_scheme vendor/syntect vendor/ferroni

# Run them if — and only if — the working tree has touched them. One `git
# status` against the paths above, which costs nothing and fires exactly while
# somebody is working on syntax.
syntax-if-touched: ## `make check` uses this: the syntax tests, only if touched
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
# fires, the rule is in AGENTS.md: kill it, find out what is wrong, and do not
# run the corpus again until you know.
#
# It runs whole: 37 s for the scopes and 87 s for the prefilter check, with
# nothing left out. The one file that used to be past 280 s was timed again and
# is not (`vendor/syntect/FORK.md`, Java's item in the plan) — which is the
# reason to time rather than to believe a note.
CORPUS_BUDGET ?= 300

conformance: ## upstream's corpus: what this colours the way Sublime says (~4 min)
	$(BUDGET) $(BUILD_BUDGET) "build" $(CARGO) test --release --no-run
	$(BUDGET) $(CORPUS_BUDGET) "conformance (scopes)" \
	  $(CARGO) test --release -- --ignored --nocapture upstreams_own_tests_say_what_this_colours
	$(BUDGET) $(CORPUS_BUDGET) "conformance (paused)" \
	  $(CARGO) test --release -- --ignored --nocapture the_parser_agrees_with_itself_paused_mid_line
	$(BUDGET) $(CORPUS_BUDGET) "conformance (prefilter)" \
	  $(CARGO) test -- --ignored --nocapture the_parser_agrees_with_the_engine

# One language of the corpus, with a budget of its own: `make corpus LANG=Java`.
#
# Always through `cargo test`, never by reaching into `target/`. The release
# directory holds the *editor* binary next to the test harnesses, they are
# named alike, and picking the newest by hand gets you the editor — which
# ignores the arguments, never exits, and looks exactly like the parser
# hanging. That mistake cost three separate measurements.
LANG ?=
CORPUS_TEST = syntax::sublime::fork_tests::upstreams_own_tests_say_what_this_colours_correctly
corpus: ## one language of the corpus: make corpus LANG=Java
	@test -n "$(LANG)" || { echo "usage: make corpus LANG=Markdown"; exit 2; }
	@MURCI_CORPUS="$(LANG)" $(BUDGET) $(CORPUS_BUDGET) "corpus $(LANG)" \
	  $(CARGO) test --release -- --ignored --nocapture --exact $(CORPUS_TEST) \
	  || echo "*** $(LANG) failed, or failed the >150-files assertion a single language cannot meet"

#> Releasing

# What is released is what GitHub has, so that has to be what is here.
release: ## publish what master has on GitHub as the next version — needs `gh`
	@git fetch --quiet origin master
	@test "$$(git rev-parse HEAD)" = "$$(git rev-parse FETCH_HEAD)" || { \
	  echo "make release: this commit is not GitHub's master. Push or pull first."; exit 2; }
	gh workflow run release.yml --ref master

#> Housekeeping

clean: ## cargo clean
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
#
# And **only** those codepoints: the file asked for is the subset that holds
# the glyphs this editor draws and nothing else, which is what `text=` on the
# stylesheet means. The whole set is 1.43 MB of five thousand icons compiled
# into the binary to draw thirty-eight of them; the subset is around 9 KB. So
# `ICON_CHARS` reads the escapes out of `src/ui/icon.rs` — the same list the
# test asserts against — and an icon added there arrives in the font on the
# next `make icons`, with the test saying so if it did not.
ICON_FONT ?= assets/fonts/MaterialSymbolsOutlined-Filled.ttf
ICON_FONT_CSS ?= https://fonts.googleapis.com/css2?family=Material+Symbols+Outlined:opsz,wght,FILL,GRAD@24,400,1,0
ICON_CHARS = $$(grep -oiE '\\u\{[0-9a-f]+\}' src/ui/icon.rs | sort -u | sed 's/\\u{\(.*\)}/\\u\1/' | tr -d '\n')

licences: ## gather the licence texts of the crates, after Cargo.lock changed
	python3 tools/crate-licences.py assets/licences/crates.md

icons: ## re-fetch the icon font from Google Fonts
	@chars=$$(printf '%b' "$(ICON_CHARS)"); \
	  test -n "$$chars" || { echo "icon font: no codepoints in src/ui/icon.rs"; exit 1; }; \
	  url=$$(curl --max-time 120 -fsSL -G -H 'User-Agent: Mozilla/4.0' --data-urlencode "text=$$chars" \
	    '$(ICON_FONT_CSS)' | grep "format('truetype')" | grep -o 'https://[^)]*'); \
	  test -n "$$url" || { echo "icon font: no truetype font in the stylesheet"; exit 1; }; \
	  curl --max-time 120 -fsSL -o $(ICON_FONT).new "$$url"
	@$(call take_font,$(ICON_FONT),icon font)

# The emoji font, the last place a character with no other font is looked for
# (`src/workers/glyphs.rs`), from Google Fonts like the icons: the static
# instance at the default weight, whole, because it is asked for any emoji.
# Its licence travels beside it in `assets/fonts/`.
EMOJI_FONT ?= assets/fonts/NotoEmoji-Regular.ttf
EMOJI_FONT_CSS ?= https://fonts.googleapis.com/css2?family=Noto+Emoji:wght@400

emoji: ## re-fetch the fallback emoji font from Google Fonts
	@url=$$(curl --max-time 120 -fsSL -H 'User-Agent: Mozilla/4.0' '$(EMOJI_FONT_CSS)' \
	    | grep "format('truetype')" | grep -o 'https://[^)]*'); \
	  test -n "$$url" || { echo "emoji font: no truetype font in the stylesheet"; exit 1; }; \
	  curl --max-time 120 -fsSL -o $(EMOJI_FONT).new "$$url"
	@$(call take_font,$(EMOJI_FONT),emoji font)

# A fetched font replaces the committed one only when it differs: $(1) the
# file, $(2) what to call it.
define take_font
if cmp -s $(1).new $(1); then \
  rm -f $(1).new; \
  echo "$(2): already up to date"; \
else \
  mv $(1).new $(1); \
  echo "$(2): updated — rebuild and commit $(1)"; \
fi
endef

install: ## build and install into INSTALL_DIR, plus a desktop entry
install: install-bin install-desktop
	@echo "installed $(BIN) to $(INSTALL_DIR)"

install-bin: build ## the binary and its icon only
	install -d "$(INSTALL_DIR)"
	install -m 755 $(TARGET) "$(INSTALL_DIR)/$(BIN)"
	install -m 644 assets/desktop/murci.svg "$(INSTALL_DIR)/$(BIN).svg"

# Desktop integration is Linux/BSD only; skip it silently elsewhere.
install-desktop: ## the .desktop entry only
	@if [ "$$(uname -s)" = "Linux" ]; then \
	  install -d "$(APPDIR)"; \
	  sed -e 's|@BIN@|$(INSTALL_DIR)/$(BIN)|' \
	      -e 's|^Icon=.*|Icon=$(INSTALL_DIR)/$(BIN).svg|' \
	    assets/desktop/murci.desktop > "$(APPDIR)/$(BIN).desktop"; \
	  update-desktop-database "$(APPDIR)" 2>/dev/null || true; \
	fi

# Only the entry outside the install folder. The folder itself is the install,
# and removing it is `rm -r` on one directory — which is also how you take the
# settings and the language servers with you, so it is not ours to guess at.
uninstall: ## remove the desktop entry (the install is one folder: rm -r it)
	rm -f "$(APPDIR)/$(BIN).desktop"
	@update-desktop-database "$(APPDIR)" 2>/dev/null || true
	@echo "removed the desktop entry; the install itself is $(INSTALL_DIR)"

# Sublime Text is the only oracle for what a syntax definition is *supposed* to
# produce: its documentation covers each feature of the format and never the
# cross-product, so every question about interaction order has to be asked of
# the application. `tools/sublime-oracle/` is the probe that asks; this copies it
# where ST will load it.
#
# ST notices a plugin file when it is written and runs `plugin_loaded()`, so
# this target *is* the run: the reports land in /tmp/murci-oracle/ a
# moment later, as JSON, and nothing appears on screen (the views the probe
# needs are unlisted output panels). Re-run it from ST's console with
# `sublime.active_window().run_command("murci_oracle")`.
#
# It goes in a package folder of its own, directly under `Packages/`, because ST
# imports plugins from a package's *top level* only — a `.py` in a subfolder of
# `Packages/User/` is never loaded, which is worth knowing once rather than
# twice. The folder is named after this project and holds nothing else, so
# removing the probe is `rm -r` on it. Nothing else under Packages is touched,
# and `Packages/User/` in particular is the user's own and is not written to.
ORACLE_DIR ?= $(HOME)/.config/sublime-text/Packages/murci-oracle

oracle: ## copy the probe into Sublime Text and run it there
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
	@# Except the definitions ST is already on record as refusing, in
	@# `answers.json`: it says so in a dialog each time it loads one, and left
	@# out they read as not loaded, which is the same answer.
	@# ORACLE_REFUSED=1 installs them too, to ask again.
	install -m 644 $$(python3 -I tools/sublime-oracle/refused.py $(if $(ORACLE_REFUSED),--all) tools/sublime-oracle/probes/reference) $(ORACLE_DIR)/reference/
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
	@echo "reports appear in /tmp/murci-oracle/ once ST reloads it"
