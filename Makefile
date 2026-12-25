# Installs for the current user by default. For everyone:
#   make build && sudo make install PREFIX=/usr/local
CARGO  ?= cargo
PREFIX ?= $(HOME)/.local
BIN    := target/release/srtrust
FILE   ?=
ARGS   ?=
BINDIR  := $(DESTDIR)$(PREFIX)/bin
APPDIR  := $(DESTDIR)$(PREFIX)/share/applications
HICOLOR := $(DESTDIR)$(PREFIX)/share/icons/hicolor

# Keep local paths (home folder, user name) out of the release binary.
CARGO_HOME ?= $(HOME)/.cargo
RELEASE_ENV := RUSTFLAGS="$(RUSTFLAGS) --remap-path-prefix=$(CARGO_HOME)=/cargo --remap-path-prefix=$(CURDIR)=/srtrust"

# Under sudo, HOME is root's: the default PREFIX would install into /root/.local.
define not_root_home
	@if [ "$$(id -u)" = 0 ] && [ "$(origin PREFIX)" = file ]; then \
		echo "as root, give PREFIX: sudo make $@ PREFIX=/usr/local (or run make $@ without sudo)"; exit 1; fi
endef

# Builds first, but never as root: that would leave root-owned files in target/.
define build_unless_root
	@if [ "$$(id -u)" != 0 ]; then $(MAKE) --no-print-directory build; \
	elif [ ! -x $(BIN) ]; then echo "$(BIN) not found: run 'make build' first, without sudo"; exit 1; fi
endef

# Tells the desktop about the change. Skipped for staged installs. An icon cache
# is only updated if there is one: a new one would hide icons added later.
define refresh
	@if [ -z "$(DESTDIR)" ]; then \
		update-desktop-database -q "$(APPDIR)" 2>/dev/null; \
		if [ -f "$(HICOLOR)/icon-theme.cache" ]; then gtk-update-icon-cache -qtf "$(HICOLOR)"; fi; \
		touch "$(HICOLOR)" 2>/dev/null; \
	fi; true
endef

.DEFAULT_GOAL := help
.PHONY: help build release debug run test fmt lint check install uninstall clean

help: ## Show this list
	@awk -F ':.*## ' '/^[a-z-]+:.*## / {printf "  make %-15s %s\n", $$1, $$2}' $(MAKEFILE_LIST)

build: ## Build the optimised app (target/release/srtrust)
	$(RELEASE_ENV) $(CARGO) build --release --locked

release: build

debug: ## Build a debug version
	$(CARGO) build

run: ## Open the window (FILE=movie.srt), or pass a command: make run ARGS="audio info movie.mkv"
	$(RELEASE_ENV) $(CARGO) run --release -- $(if $(FILE),"$(FILE)") $(ARGS)

test: ## Run the Rust tests
	$(CARGO) test --locked

lint: ## Check formatting and common mistakes
	$(CARGO) fmt --all --check
	$(CARGO) clippy --all-targets --locked -- -D warnings

fmt: ## Format the code
	$(CARGO) fmt --all

check: lint test ## What CI runs: do this before a push

install: ## Build and install the program, menu entry and icon
	$(not_root_home)
	$(build_unless_root)
	install -Dm755 $(BIN) "$(BINDIR)/srtrust"
	install -Dm644 assets/srtrust.desktop "$(APPDIR)/srtrust.desktop"
	sed -i 's|^Exec=srtrust|Exec=$(PREFIX)/bin/srtrust|' "$(APPDIR)/srtrust.desktop"
	install -Dm644 assets/icon-256.png "$(HICOLOR)/256x256/apps/srtrust.png"
	$(refresh)

uninstall: ## Remove what install added
	$(not_root_home)
	rm -f "$(BINDIR)/srtrust" "$(APPDIR)/srtrust.desktop" "$(HICOLOR)/256x256/apps/srtrust.png"
	$(refresh)

clean: ## Remove build output
	$(CARGO) clean
