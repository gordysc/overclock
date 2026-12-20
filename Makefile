# Everyday commands for Overclock. Run `make` to list them, or `make check/help` for one section.
# docs/development.md lists the prerequisites.

DESKTOP := apps/desktop

# What cli/run and collector/run pass to the program: make cli/run ARGS=--version
ARGS ?=

# pnpm installs again only when a manifest or lockfile is newer than its stamp.
DESKTOP_MODULES := $(DESKTOP)/node_modules/.make-install
DOCS_MODULES := docs/node_modules/.make-install

# $(call section,<ansi color code>,<title>): print a colored section header with dividers
define section
	@printf '\n\033[1;$(1)m%s\033[0m\n' '────────────────────────────────────────────────────'
	@printf '\033[1;$(1)m $(2)\033[0m\n'
	@printf '\033[1;$(1)m%s\033[0m\n' '────────────────────────────────────────────────────'
endef

# $(call print_targets,<prefix>): print the ## comment lines whose target matches the prefix, target names in cyan
define print_targets
	@sed -n 's/^## //p' $(MAKEFILE_LIST) | grep '^$(1)' | awk -F': ' '{ printf "  \033[36m%-18s\033[0m %s\n", $$1, $$2 }'
endef

# ==================================================================================== #
# HELPERS
# ==================================================================================== #

## help: show this help message
.PHONY: help
help:
	$(call section,33,📖 HELP)
	$(call print_targets,help)
	$(call section,36,🔧 DEV)
	$(call print_targets,dev/)
	$(call section,34,🔥 APP)
	$(call print_targets,app/)
	$(call section,31,🦀 CLI)
	$(call print_targets,cli/)
	$(call section,35,📡 COLLECTOR)
	$(call print_targets,collector/)
	$(call section,33,📚 DOCS)
	$(call print_targets,docs/)
	$(call section,32,✅ CHECK)
	$(call print_targets,check/)

.PHONY: dev/help app/help cli/help collector/help docs/help check/help
dev/help app/help cli/help collector/help docs/help check/help: %/help:
	@echo 'Usage:'
	$(call print_targets,$*/)

.DEFAULT_GOAL := help

$(DESKTOP_MODULES) $(DOCS_MODULES): %/node_modules/.make-install: %/package.json %/pnpm-lock.yaml
	pnpm --dir $* install --frozen-lockfile
	@touch $@

$(DESKTOP_MODULES): $(DESKTOP)/pnpm-workspace.yaml

# ==================================================================================== #
# DEV
# ==================================================================================== #

## dev/help: show the help for the dev section

## dev/setup: install the frontend packages, then build the headless crates and the collector
.PHONY: dev/setup
dev/setup: $(DESKTOP_MODULES)
	cargo build --locked
	dotnet build collector

## dev/bindings: write the TypeScript types again after a change to the client schema
.PHONY: dev/bindings
dev/bindings:
	cargo test --locked -p overclock-protocol --lib -- --ignored regenerate_bindings

# ==================================================================================== #
# APP
# ==================================================================================== #

## app/help: show the help for the app section

## app/run: run the desktop with hot reload
.PHONY: app/run
app/run: $(DESKTOP_MODULES)
	pnpm --dir $(DESKTOP) tauri dev

## app/web: run only the frontend, in a browser
.PHONY: app/web
app/web: $(DESKTOP_MODULES)
	pnpm --dir $(DESKTOP) dev

## app/build: build the desktop into target/release/overclock-desktop
.PHONY: app/build
app/build: $(DESKTOP_MODULES)
	pnpm --dir $(DESKTOP) tauri build --no-bundle -- --locked

# ==================================================================================== #
# CLI
# ==================================================================================== #

## cli/help: show the help for the cli section

## cli/run: run the command line (ARGS=--version)
.PHONY: cli/run
cli/run:
	cargo run --locked -p overclock -- $(ARGS)

## cli/build: build the command line into target/release/overclock
.PHONY: cli/build
cli/build:
	cargo build --release --locked -p overclock

# ==================================================================================== #
# COLLECTOR
# ==================================================================================== #

## collector/help: show the help for the collector section

## collector/run: run the collector (ARGS=--version)
.PHONY: collector/run
collector/run:
	dotnet run --project collector/Overclock.Collector -- $(ARGS)

## collector/restore: update the NuGet lockfiles after a change to Directory.Packages.props
.PHONY: collector/restore
collector/restore:
	dotnet restore collector

# ==================================================================================== #
# DOCS
# ==================================================================================== #

## docs/help: show the help for the docs section

## docs/run: serve the architecture site with hot reload
.PHONY: docs/run
docs/run: $(DOCS_MODULES)
	pnpm --dir docs dev

## docs/preview: build the architecture site and serve the result
.PHONY: docs/preview
docs/preview: check/docs
	pnpm --dir docs preview

# ==================================================================================== #
# CHECK
# ==================================================================================== #

# Each target from check/rust to check/docs runs the commands of one CI job. Change them together.

## check/help: show the help for the check section

## check/quick: check the formatting, lints and types, without the desktop crate or any tests
.PHONY: check/quick
check/quick: $(DESKTOP_MODULES)
	cargo fmt --all --check
	cargo clippy --locked --all-targets -- -D warnings
	pnpm --dir $(DESKTOP) check

## check/all: run every check that CI runs, one target for each job
.PHONY: check/all
check/all: check/rust check/deps check/frontend check/collector check/docs check/desktop

## check/rust: format, lint and test the headless crates, and keep them free of Tauri
.PHONY: check/rust
check/rust:
	cargo fmt --all --check
	scripts/check-headless.sh
	cargo clippy --locked --all-targets -- -D warnings
	cargo test --locked

## check/deps: check the licenses, advisories and sources of Rust dependencies (needs cargo-deny)
.PHONY: check/deps
check/deps:
	cargo deny --workspace --locked check

## check/frontend: check the format, lints and types of the frontend, and test it
.PHONY: check/frontend
check/frontend: $(DESKTOP_MODULES)
	pnpm --dir $(DESKTOP) check
	pnpm --dir $(DESKTOP) test

## check/collector: build and test the collector
.PHONY: check/collector
check/collector:
	dotnet build collector
	dotnet test --solution collector/Overclock.Collector.slnx --no-build

## check/docs: build the architecture site
.PHONY: check/docs
check/docs: $(DOCS_MODULES)
	pnpm --dir docs build

## check/desktop: lint, test and build the desktop crate (needs WebKitGTK)
.PHONY: check/desktop
check/desktop: $(DESKTOP_MODULES)
	cargo clippy --locked -p overclock-desktop --all-targets -- -D warnings
	cargo test --locked -p overclock-desktop
	pnpm --dir $(DESKTOP) tauri build --debug --no-bundle -- --locked

## check/fix: format the Rust and frontend code, and apply the lint fixes
.PHONY: check/fix
check/fix: $(DESKTOP_MODULES)
	cargo clippy --locked --workspace --all-targets --fix --allow-dirty --allow-staged
	cargo fmt --all
	pnpm --dir $(DESKTOP) check --fix
