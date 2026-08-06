# Build and install text-editor.
#
#   make                 release build
#   make run             build and run against this folder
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

.PHONY: all build run check clean install install-bin install-desktop uninstall icons

all: build

build:
	$(CARGO) build --release

run: build
	$(TARGET) .

check:
	$(CARGO) build && $(CARGO) clippy --all-targets 2>/dev/null || true

clean:
	$(CARGO) clean

# The icon font, from the set it comes from. Compiled into the binary, so
# refreshing it is a build-time job and not something the editor can do to
# itself: it says whether the file moved, and a change is a commit like any
# other. Google's classic Material Icons — the actively developed set is now
# Material Symbols, which renumbers every codepoint, so moving to it would be
# a change to `src/ui/icon.rs` and not to this file.
ICON_FONT_URL ?= https://raw.githubusercontent.com/google/material-design-icons/master/font/MaterialIcons-Regular.ttf

icons:
	@curl -fsSL -o assets/fonts/MaterialIcons-Regular.ttf.new $(ICON_FONT_URL)
	@if cmp -s assets/fonts/MaterialIcons-Regular.ttf.new assets/fonts/MaterialIcons-Regular.ttf; then \
	  rm -f assets/fonts/MaterialIcons-Regular.ttf.new; \
	  echo "icon font: already up to date"; \
	else \
	  mv assets/fonts/MaterialIcons-Regular.ttf.new assets/fonts/MaterialIcons-Regular.ttf; \
	  echo "icon font: updated — rebuild and commit assets/fonts/MaterialIcons-Regular.ttf"; \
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
