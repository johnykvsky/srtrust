PREFIX ?= $(HOME)/.local
BIN    := srtrust
ARGS   ?=
SHARE  := $(DESTDIR)$(PREFIX)/share

# Keep local paths (home folder, user name) out of the release binary.
CARGO_HOME ?= $(HOME)/.cargo
RELEASE_ENV := RUSTFLAGS="$(RUSTFLAGS) --remap-path-prefix=$(CARGO_HOME)=/cargo --remap-path-prefix=$(CURDIR)=/srtrust"

.DEFAULT_GOAL := help
.PHONY: help build release run test fmt lint check install uninstall clean

help: ## Show this help
	@grep -E '^[a-z-]+:.*## ' $(MAKEFILE_LIST) | awk -F ':.*## ' '{printf "  %-13s %s\n", $$1, $$2}'

build: ## Build a debug version
	cargo build

release: ## Build an optimized version (target/release/srtrust)
	$(RELEASE_ENV) cargo build --release

run: ## Open the window, or pass a command: make run ARGS="audio info movie.mkv"
	$(RELEASE_ENV) cargo run --release -- $(ARGS)

test: ## Run the Rust tests
	cargo test --locked

fmt: ## Format the code
	cargo fmt

lint: ## Check formatting and run clippy
	cargo fmt --check
	cargo clippy --all-targets --locked -- -D warnings

check: lint test ## Run lint and tests

install: release ## Install the program, menu entry and icon to PREFIX (default: ~/.local)
	install -Dm755 target/release/$(BIN) "$(DESTDIR)$(PREFIX)/bin/$(BIN)"
	install -Dm644 assets/srtrust.desktop "$(SHARE)/applications/srtrust.desktop"
	install -Dm644 assets/icon-256.png "$(SHARE)/icons/hicolor/256x256/apps/srtrust.png"

uninstall: ## Remove what install added
	rm -f "$(DESTDIR)$(PREFIX)/bin/$(BIN)" "$(SHARE)/applications/srtrust.desktop" "$(SHARE)/icons/hicolor/256x256/apps/srtrust.png"

clean: ## Remove build output
	cargo clean
