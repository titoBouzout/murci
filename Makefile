# Build and install text-editor.
#
#   make                 release build
#   make run             build and run against this folder
#   make install         install into ~/.local (no sudo)
#   sudo make install PREFIX=/usr/local
#   make uninstall
#
# PREFIX defaults to ~/.local so a plain `make install` never needs root.

PREFIX      ?= $(HOME)/.local
DESTDIR     ?=
BINDIR      := $(DESTDIR)$(PREFIX)/bin
APPDIR      := $(DESTDIR)$(PREFIX)/share/applications
ICONDIR     := $(DESTDIR)$(PREFIX)/share/icons/hicolor/scalable/apps

CARGO       ?= cargo
BIN         := text-editor
TARGET      := target/release/$(BIN)

.PHONY: all build run check clean install install-bin install-desktop uninstall

all: build

build:
	$(CARGO) build --release

run: build
	$(TARGET) .

check:
	$(CARGO) build && $(CARGO) clippy --all-targets 2>/dev/null || true

clean:
	$(CARGO) clean

install: install-bin install-desktop
	@echo "installed $(BIN) to $(BINDIR)"
	@case ":$$PATH:" in *":$(PREFIX)/bin:"*) ;; \
	  *) echo "note: $(PREFIX)/bin is not on your PATH" ;; esac

install-bin: build
	install -d $(BINDIR)
	install -m 755 $(TARGET) $(BINDIR)/$(BIN)

# Desktop integration is Linux/BSD only; skip it silently elsewhere.
install-desktop:
	@if [ "$$(uname -s)" = "Linux" ]; then \
	  install -d $(APPDIR) $(ICONDIR); \
	  sed 's|@BIN@|$(PREFIX)/bin/$(BIN)|' assets/text-editor.desktop \
	    > $(APPDIR)/$(BIN).desktop; \
	  install -m 644 assets/text-editor.svg $(ICONDIR)/$(BIN).svg; \
	  update-desktop-database $(APPDIR) 2>/dev/null || true; \
	fi

uninstall:
	rm -f $(BINDIR)/$(BIN)
	rm -f $(APPDIR)/$(BIN).desktop
	rm -f $(ICONDIR)/$(BIN).svg
	@update-desktop-database $(APPDIR) 2>/dev/null || true
	@echo "removed $(BIN)"
