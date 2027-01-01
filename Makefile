.DEFAULT_GOAL := help

CARGO ?= cargo
RUSTUP ?= rustup
PYTHON ?= python3
FISH ?= fish
CARGO_FLAGS ?= --locked
ARGS ?=
TEST_SCOPE ?= --workspace --exclude tessera-integration-tests
TEST_ARGS ?=
CLIPPY_ARGS ?= -D warnings
CARGO_TARGET_DIR ?= target
export CARGO_TARGET_DIR

EXEEXT ?= $(if $(filter Windows_NT,$(OS)),.exe,)
TESSERA_BIN = $(CARGO_TARGET_DIR)/debug/tessera$(EXEEXT)
XTASK = $(CARGO) run $(CARGO_FLAGS) --package xtask --

.PHONY: help build build-release build-check build-e2e run \
	test test-unit test-integration test-integration-debug test-e2e \
	test-smoke test-packaging test-fish _require-nextest \
	lint lint-format lint-clippy format \
	dependencies dependencies-tools dependencies-test \
	generate-proto generate-manpages generate-icons clean clean-release

help: ## Show target families and descriptions (default)
	@awk 'BEGIN { print "Tessera development targets" } \
		/^## / { printf "\n%s\n", substr($$0, 4) } \
		/^[a-zA-Z0-9_-]+:.*## / { split($$0, entry, /:.*## /); printf "  %-25s %s\n", entry[1], entry[2] } \
		END { print "\nSee CONTRIBUTING.md for prerequisites, arguments and examples." }' $(MAKEFILE_LIST)

## Build and run
build: ## Build Tessera and its bundled components in debug mode
	$(CARGO) build $(CARGO_FLAGS) --bin tessera $(ARGS)

build-release: ## Build Tessera with the release profile
	$(CARGO) build $(CARGO_FLAGS) --release --bin tessera $(ARGS)

build-check: ## Check all workspace targets without producing executables
	$(CARGO) check $(CARGO_FLAGS) --workspace --all-targets $(ARGS)

build-e2e: ## Build the SSH test binary using the existing platform-specific xtask
	$(XTASK) ci e2e --build

run: ## Build and run Tessera; pass application arguments with ARGS
	$(CARGO) run $(CARGO_FLAGS) --bin tessera -- $(ARGS)

## Test
test: test-unit ## Run workspace unit tests (integration and SSH tests are separate)

test-unit: ## Test workspace crates, excluding the whole-app integration package
	$(CARGO) test $(CARGO_FLAGS) $(TEST_SCOPE) $(ARGS) -- $(TEST_ARGS)

test-integration: _require-nextest ## Run whole-app integration tests with process isolation
	$(XTASK) integration-test -- $(ARGS)

test-integration-debug: _require-nextest ## Run integration tests without optimizing dependencies
	$(XTASK) integration-test --no-opt -- $(ARGS)

test-e2e: build-e2e ## Run the five active root SSH cases; requires the disposable SSH container
	$(CARGO) test $(CARGO_FLAGS) -p tessera --lib --no-default-features $(ARGS) tests::e2e::cases:: -- --ignored --nocapture --test-threads=1 $(TEST_ARGS)

test-smoke: build ## Run the real PTY launch, detach/reattach, isolation and retention checks
	$(PYTHON) tests/tessera_smoke.py "$(TESSERA_BIN)"
	$(PYTHON) tests/tessera_saved_session_retention.py "$(TESSERA_BIN)"
	$(PYTHON) tests/tessera_debug_retention.py "$(TESSERA_BIN)"
	$(PYTHON) tests/tessera_plugin_cache_retention.py "$(TESSERA_BIN)"

test-packaging: build ## Check installer inputs and verify a Debian package round trip (Linux)
	$(PYTHON) tests/tessera_packaging.py "$(TESSERA_BIN)"

test-fish: build ## Check Fish completion coexistence with upstream in both load orders
	$(PYTHON) tests/tessera_fish_completions.py "$(TESSERA_BIN)" "$(FISH)"

_require-nextest:
	@$(CARGO) nextest --version >/dev/null 2>&1 || { \
		printf '%s\n' 'cargo-nextest is required for process isolation; run make dependencies-test.' >&2; \
		exit 1; \
	}

## Lint and format
lint: lint-format lint-clippy ## Check formatting and run Clippy

lint-format: ## Check Rust formatting without changing files
	$(CARGO) fmt --all -- --check

lint-clippy: ## Run Clippy across workspace targets; pass lint options with CLIPPY_ARGS
	$(CARGO) clippy $(CARGO_FLAGS) --workspace --all-targets $(ARGS) -- $(CLIPPY_ARGS)

format: ## Apply Rust formatting
	$(CARGO) fmt --all

## Dependencies
dependencies: ## Fetch locked Rust dependencies (no OS package installation)
	$(CARGO) fetch $(CARGO_FLAGS) $(ARGS)

dependencies-tools: ## Install rustfmt and Clippy for the repository toolchain
	$(RUSTUP) component add rustfmt clippy

dependencies-test: ## Install cargo-nextest for integration testing
	$(CARGO) install $(CARGO_FLAGS) cargo-nextest $(ARGS)

## Generate
generate-proto: ## Regenerate checked-in protobuf bindings (requires protoc)
	$(XTASK) proto

generate-manpages: ## Generate man pages under the Cargo target directory
	$(XTASK) manpage

generate-icons: ## Regenerate the project logo and Windows installer artwork from logo.svg
	$(PYTHON) assets/generate-icons.py

## Clean
clean: ## Remove Cargo build artifacts in the selected target directory
	$(CARGO) clean $(ARGS)

clean-release: ## Remove release-profile Cargo artifacts only
	$(CARGO) clean --release $(ARGS)
