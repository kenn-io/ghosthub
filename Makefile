SHELL = /bin/bash
.DEFAULT_GOAL := help

PYTHON ?= python3
UV ?= uv
SWIFT ?= swift
CARGO ?= cargo
GHOSTHUB_APP ?= Ghosthub
HOST_KEY ?= local
LIBGHOSTTY_ZIG ?=
LIBGHOSTTY_GIT ?=
LIBGHOSTTY_XCRUN ?=
LIBGHOSTTY_XCFRAMEWORK_TARGET ?= aarch64
LIBGHOSTTY_OPTIMIZE ?= Debug
# Themes, shell integration, and terminfo staged by the libghostty bootstrap.
# Bundles copy this tree into Contents/Resources.
LIBGHOSTTY_SHARE_DIR ?= $(abspath .build/libghostty/share)
DIST_ROOT ?= dist
DEBUG_ROOT ?= $(DIST_ROOT)/debug
RELEASE_ROOT ?= $(DIST_ROOT)/release
NIGHTLY_RELEASE_ROOT ?= $(DIST_ROOT)/nightly
DEBUG_APP_PATH ?= $(DEBUG_ROOT)/$(GHOSTHUB_APP).app
RELEASE_APP_PATH ?= $(RELEASE_ROOT)/$(GHOSTHUB_APP).app
RELEASE_BUNDLE_ID ?= com.ghosthub
RELEASE_CHANNEL ?= stable
# Only the release workflow sets this. Other stable bundles carry their git
# description, which telemetry reports instead of the release version.
OFFICIAL_RELEASE ?=
NIGHTLY_SPARKLE_FEED_URL ?=
NIGHTLY_SPARKLE_PUBLIC_ED_KEY ?=
NIGHTLY_SOURCE_REVISION ?=
NIGHTLY_BUILD_DATE ?=
DEBUG_BUNDLE_ID ?= $(RELEASE_BUNDLE_ID).debug
RELEASE_VERSION_FILE ?= RELEASE_VERSION
RELEASE_APP_VERSION ?= $(shell tr -d '[:space:]' < "$(RELEASE_VERSION_FILE)")
ifeq ($(origin DEVELOPMENT_APP_VERSION),undefined)
DEVELOPMENT_APP_VERSION := $(shell $(PYTHON) tools/development_version.py --component short)
endif
ifeq ($(origin DEVELOPMENT_VERSION_DESCRIPTION),undefined)
DEVELOPMENT_VERSION_DESCRIPTION := $(shell $(PYTHON) tools/development_version.py --component display)
endif
RELEASE_BUILD_VERSION ?= $(shell git rev-list --count HEAD 2>/dev/null || echo 0)
RELEASE_MIN_MACOS ?= 15.0

# SwiftPM's default build system in Swift 6.4 records the deployment target as
# the linked SDK version (`sdk 15.0` in LC_BUILD_VERSION). WebKit and AppKit
# gate behavior on the main executable's linked SDK, so a bundle carrying that
# stamp runs in macOS 15 compatibility mode while Swift tests (hosted by Xcode's
# current-SDK swiftpm-testing-helper) and CI-built releases do not. Stamp the
# SDK the binary was actually linked against so all three agree.
stamp_linked_sdk = vtool -set-build-version macos "$(RELEASE_MIN_MACOS)" \
	"$$(xcrun --show-sdk-version)" -replace -output "$(1)" "$(1)"

APP_ICON_PATH ?= Resources/AppIcon/Ghosthub.icns
APP_ENTITLEMENTS_PATH ?= Resources/Ghosthub.entitlements
APP_COPYRIGHT ?= Copyright © 2026 Kenn Software LLC. Licensed under the Apache License 2.0.
APP_LICENSE_PATH ?= LICENSE
KWT_REPOSITORY ?= https://github.com/kenn-io/kwt.git
KWT_REF ?= $(shell tr -d '[:space:]' < KWT_REVISION)
KWT_SOURCE_DIR ?= $(abspath .build/kwt-source)
KWT_BINARY_PATH ?= $(abspath .build/kwt/kwt)
KWT_VARIANTS_DIR ?= $(abspath .build/kwt/variants)
HERDR_BINARY_PATH ?= $(shell command -v herdr 2>/dev/null)
ZELLIJ_TEST_REVISION := 81f56e1aed4e17b822af5cb382a8f524e35f3eae
ZELLIJ_BINARY_PATH ?= $(abspath .build/zellij-test/bin/zellij)
THIRD_PARTY_LICENSES_DIR ?= LICENSES
RUST_DIR ?= rust

# Only the helper this Makefile builds is the pinned one. A developer-supplied
# KWT_BINARY_PATH must not inherit the pin's provenance in the bundle, so ask
# that binary to identify itself instead. An explicit KWT_VERSION or
# KWT_SOURCE_REVISION still wins either way, which is how release CI records
# the helper it built.
KWT_REPORTED_VERSION = $(shell "$(KWT_BINARY_PATH)" --version 2>/dev/null \
	| sed -n '1s/^kwt version //p')
ifeq ($(origin KWT_BINARY_PATH),file)
KWT_VERSION ?= $(KWT_REF)
KWT_SOURCE_REVISION ?= $(KWT_REF)
else
KWT_VERSION ?= $(or $(KWT_REPORTED_VERSION),unknown)
KWT_SOURCE_REVISION ?= unpinned
endif
SWIFT_TEST_FILTER ?=
# Set SWIFT_SKIP_BUILD=1 when tests are already compiled (for example after
# `make swift-warning-check` in CI) so timed test targets reuse that build
# instead of recompiling under different compiler flags.
SWIFT_SKIP_BUILD ?=

.PHONY: help ensure-go ensure-node ensure-tmux bootstrap-kwt bootstrap-kwt-variants ensure-kwt ensure-kwt-variants bootstrap-libghostty bootstrap-libghostty-release check-libghostty check-libghostty-release test-libghostty-bootstrap test-stage-release-app-bundles test-assemble-app-bundle test-kwt-contract test-essential-workflows test-ssh-authentication-live test-ssh-authentication-docker build swift-warning-check build-release debug-app release-app release-dmg release-appcast nightly-app nightly-dmg nightly-appcast run-release-app run-app swift-test test-tmux-attach purge-test-tmux python-test test rust-format-check rust-test rust-test-wsl-live rust-test-ssh-controller-live rust-lint rust-deny rust-check smoke-test docs-build docs-serve site-docs-serve reset-app-state install-hooks format format-check

help:
	@printf '%s\n' \
		'Ghosthub developer shortcuts' \
		'' \
		'Targets:' \
		'  make clean' \
		'      Remove local build artifacts and dependencies.' \
		'  make bootstrap-kwt' \
		'      Build the exact kwt revision embedded by local debug app bundles.' \
		'  make bootstrap-kwt-variants' \
		'      Cross-compile the pinned remote kwt helper matrix.' \
		'  make bootstrap-libghostty' \
		'      Fetch the pinned Ghostty source, build libghostty, and stage the local artifacts.' \
		'  make check-libghostty' \
		'      Verify that the staged libghostty artifacts match the pinned Ghostty revision.' \
		'  make test-libghostty-bootstrap' \
		'      Run the bootstrap Python tests via uv-managed pytest.' \
		'  make test-stage-release-app-bundles' \
		'      Run the Ghosthub.app SwiftPM resource-bundle staging tests.' \
		'  make test-assemble-app-bundle' \
		'      Run the shared Ghosthub.app bundle assembly Python tests via uv-managed pytest.' \
		'  make test-kwt-contract' \
		'      Exercise the exact pinned kwt helper through its daemon-backed project lifecycle.' \
		'  make test-essential-workflows' \
		'      Run the pinned kwt contract and focused host, inventory, sidebar, and tmux workflows.' \
		'  make test-zellij-attach ZELLIJ_BINARY_PATH=/path/to/zellij' \
		'      Attach to isolated existing Zellij sessions through a native macOS terminal.' \
		'  make build' \
		'      Build the Swift package.' \
		'  make build-release' \
		'      Build the release Ghosthub binary with release-optimized libghostty.' \
		'  make debug-app' \
		'      Package a debug Ghosthub.app bundle under $(DEBUG_ROOT).' \
		'  make release-app' \
		'      Package a release Ghosthub.app bundle under $(RELEASE_ROOT).' \
		'  make release-dmg' \
		'      Build a release DMG. If Apple signing/notary env vars are set, it signs and notarizes it.' \
		'  make nightly-app' \
		'      Package the release-optimized app with the nightly display name, feed, and key.' \
		'  make nightly-dmg' \
		'      Build a nightly DMG through the release signing and notarization path.' \
		'  make nightly-appcast' \
		'      Generate the nightly appcast for the current workflow run and attempt.' \
		'  make run-release-app' \
		'      Build and open the packaged release Ghosthub.app bundle.' \
		'  make run-app' \
		'      Build and open the debug Ghosthub.app bundle.' \
		'  make swift-test' \
		'      Run SwiftPM tests. Set SWIFT_TEST_FILTER=... for a narrower slice.' \
		'  make test-ssh-authentication-live GHOSTHUB_SSH_INTEGRATION_DESTINATION=user@host' \
		'      Exercise pinned kwt SSH leases; optionally set GHOSTHUB_SSH_PROXYJUMP_INTEGRATION_DESTINATION.' \
		'  make test-ssh-authentication-docker' \
		'      Exercise direct and ProxyJump kwt SSH leases against isolated Docker hosts.' \
		'  make test-tmux-attach' \
		'      Run the native tmux attachment tests.' \
		'  make purge-test-tmux' \
		'      Stop leaked test tmux processes and remove their sockets.' \
		'  make python-test' \
		'      Run the full Python test suite via uv-managed pytest.' \
		'  make test' \
		'      Run both the Swift and Python test suites.' \
		'  make rust-check' \
		'      Run Rust formatting, tests, checks, and clippy for the current platform.' \
		'  make rust-build' \
		'      Build the native Rust application for the current platform.' \
		'  make rust-test-kwt-live' \
		'      Test Linux project/worktree workflows with Bubblewrap and the pinned helper.' \
		'  make rust-test-kwt-pr-live' \
		'      Test protected GitHub imports on Linux; requires KWT_GITHUB_TOKEN.' \
		'  make rust-test-wsl-live' \
		'      Run the isolated WSL2 terminal and workspace acceptance suites.' \
		'  make rust-test-ssh-controller-live GHOSTHUB_KWT_CONTROLLER_BUNDLE_TEST=/absolute/path/to/kwt.exe' \
		'      Validate the pinned native KWT SSH route contract without connecting.' \
		'  make rust-test-ssh-pr-live' \
		'      Test GitHub imports over isolated SSH; requires KWT_GITHUB_TOKEN.' \
		'  make rust-test-ssh-live' \
		'      Exercise native Linux SSH attachment with a disposable OpenSSH server.' \
		'  make rust-deny' \
		'      Check the complete Windows/Linux Rust dependency graph with cargo-deny.' \
		'  make rust-capture SCREENSHOT_DIR=/path [CAPTURE_SCENARIO=tools/rust_capture/sidebar.sh]' \
		'      Screenshot the Linux Rust app in a Docker container with synthetic state.' \
		'  make format' \
		'      Apply the repository SwiftFormat rules in place.' \
		'  make format-check' \
		'      Report Swift files that do not match the repository SwiftFormat rules.' \
		'  make smoke-test' \
		'      Run terminal runtime smoke tests (requires bootstrapped libghostty).' \
		'  make docs-build' \
		'      Build the Zensical documentation site under docs/site.' \
		'  make docs-serve' \
		'      Serve the internal Zensical engineering documentation locally.' \
		'  make site-docs-serve' \
		'      Serve the public Zensical user documentation locally.' \
		'  make reset-app-state' \
		'      Delete all Ghosthub preferences, database, config, and window state to simulate a first-run experience.' \
		'' \
		'Useful overrides:' \
		'  LIBGHOSTTY_ZIG=/opt/homebrew/bin/zig' \
		'  UV=uv' \
		'  LIBGHOSTTY_GIT=/opt/homebrew/bin/git' \
		'  LIBGHOSTTY_XCRUN=/usr/bin/xcrun' \
		'  LIBGHOSTTY_XCFRAMEWORK_TARGET=aarch64' \
		'  LIBGHOSTTY_OPTIMIZE=ReleaseFast' \
		'  RELEASE_ROOT=dist/release' \
		'  DEVELOPMENT_APP_VERSION=X.Y.Z' \
		'  DEVELOPMENT_VERSION_DESCRIPTION=X.Y.Z-N-gHASH' \
		'  RELEASE_VERSION_FILE=/path/to/release-version' \
		'  RELEASE_APP_VERSION=X.Y.Z' \
		'  RELEASE_BUILD_VERSION=123' \
		'  KWT_BINARY_PATH=/absolute/path/to/kwt' \
		'  SWIFT_TEST_FILTER=WorkspaceDatabaseTests' \
		'  HOST_KEY=local' \
		'' \
		'Notes:' \
		'  bootstrap-libghostty is idempotent: if the staged artifacts already match the pinned Ghostty revision, it exits without rebuilding.' \
		'  Debug and release libghostty variants are cached separately; switching LIBGHOSTTY_OPTIMIZE modes re-activates the requested variant into .build/libghostty and only rebuilds when that cached variant is missing or stale.' \
		'  bootstrap-libghostty and check-libghostty prefer LIBGHOSTTY_ZIG first, then zig from PATH, and finally /opt/homebrew/bin/zig as a fallback.' \
		'  libghostty bootstrap requires a full Xcode install and the Metal Toolchain, not just Command Line Tools.'

ensure-go:
	@if ! command -v go >/dev/null; then \
		if [[ "$${GITHUB_ACTIONS:-}" == "true" \
			&& "$$(uname -s)" == "Darwin" \
			&& -x /opt/homebrew/bin/brew ]]; then \
			/opt/homebrew/bin/brew install go; \
		else \
			printf 'Go is required to build the pinned kwt helper.\n' >&2; \
			exit 1; \
		fi; \
	fi

ensure-node:
	@if ! command -v node >/dev/null; then \
		printf "Node.js is required for Rust UI JavaScript tests. Install it with 'mise install node' or your package manager.\n" >&2; \
		exit 1; \
	fi

bootstrap-kwt: ensure-go
	@tools/build_pinned_kwt.sh \
		"$(KWT_REPOSITORY)" \
		"$(KWT_REF)" \
		"$(KWT_SOURCE_DIR)" \
		"$(KWT_BINARY_PATH)"

bootstrap-kwt-variants:
	@tools/build_pinned_kwt_variants.sh \
		"$(KWT_REPOSITORY)" \
		"$(KWT_REF)" \
		"$(KWT_SOURCE_DIR)" \
		"$(KWT_VARIANTS_DIR)" \
		"$(abspath tools/build_pinned_kwt.sh)"
	@$(UV) run --frozen $(PYTHON) tools/validate_kwt_variants.py \
		--variants-dir "$(KWT_VARIANTS_DIR)" \
		--revision "$(KWT_REF)"

ensure-kwt:
	@if [[ "$(origin KWT_BINARY_PATH)" == "file" ]]; then \
		$(MAKE) --no-print-directory bootstrap-kwt; \
	elif [[ ! -x "$(KWT_BINARY_PATH)" ]]; then \
		printf 'KWT_BINARY_PATH must name an existing executable kwt binary.\n' >&2; \
		exit 1; \
	fi

ensure-kwt-variants:
	@if [[ "$(origin KWT_VARIANTS_DIR)" == "file" ]]; then \
		$(MAKE) --no-print-directory bootstrap-kwt-variants; \
	else \
		$(UV) run --frozen $(PYTHON) tools/validate_kwt_variants.py \
			--variants-dir "$(KWT_VARIANTS_DIR)" \
			--revision "$(KWT_REF)"; \
	fi

bootstrap-libghostty:
	@set -euo pipefail; \
	cmd=($(UV) run --frozen $(PYTHON) tools/bootstrap_libghostty.py); \
	zig_path="$(LIBGHOSTTY_ZIG)"; \
	if [[ -z "$$zig_path" ]]; then \
		zig_path="$$(command -v zig || true)"; \
	fi; \
	if [[ -z "$$zig_path" && -x /opt/homebrew/bin/zig ]]; then \
		zig_path=/opt/homebrew/bin/zig; \
	fi; \
	if [[ -n "$$zig_path" ]]; then \
		cmd+=(--zig "$$zig_path"); \
	fi; \
	if [[ -n "$(LIBGHOSTTY_GIT)" ]]; then \
		cmd+=(--git "$(LIBGHOSTTY_GIT)"); \
	fi; \
	if [[ -n "$(LIBGHOSTTY_XCRUN)" ]]; then \
		cmd+=(--xcrun "$(LIBGHOSTTY_XCRUN)"); \
	fi; \
	if [[ -n "$(LIBGHOSTTY_OPTIMIZE)" ]]; then \
		cmd+=(--optimize "$(LIBGHOSTTY_OPTIMIZE)"); \
	fi; \
	if [[ -n "$(LIBGHOSTTY_XCFRAMEWORK_TARGET)" ]]; then \
		cmd+=(--xcframework-target "$(LIBGHOSTTY_XCFRAMEWORK_TARGET)"); \
	fi; \
	if [[ -n "$(LIBGHOSTTY_QUIET_NOOP)" ]]; then \
		cmd+=(--quiet-noop); \
	else \
		printf 'Running:'; \
		printf ' %q' "$${cmd[@]}"; \
		printf '\n'; \
	fi; \
	"$${cmd[@]}"

check-libghostty:
	@set -euo pipefail; \
	cmd=($(UV) run --frozen $(PYTHON) tools/bootstrap_libghostty.py --check); \
	zig_path="$(LIBGHOSTTY_ZIG)"; \
	if [[ -z "$$zig_path" ]]; then \
		zig_path="$$(command -v zig || true)"; \
	fi; \
	if [[ -z "$$zig_path" && -x /opt/homebrew/bin/zig ]]; then \
		zig_path=/opt/homebrew/bin/zig; \
	fi; \
	if [[ -n "$$zig_path" ]]; then \
		cmd+=(--zig "$$zig_path"); \
	fi; \
	if [[ -n "$(LIBGHOSTTY_GIT)" ]]; then \
		cmd+=(--git "$(LIBGHOSTTY_GIT)"); \
	fi; \
	if [[ -n "$(LIBGHOSTTY_XCRUN)" ]]; then \
		cmd+=(--xcrun "$(LIBGHOSTTY_XCRUN)"); \
	fi; \
	if [[ -n "$(LIBGHOSTTY_OPTIMIZE)" ]]; then \
		cmd+=(--optimize "$(LIBGHOSTTY_OPTIMIZE)"); \
	fi; \
	if [[ -n "$(LIBGHOSTTY_XCFRAMEWORK_TARGET)" ]]; then \
		cmd+=(--xcframework-target "$(LIBGHOSTTY_XCFRAMEWORK_TARGET)"); \
	fi; \
	printf 'Running:'; \
	printf ' %q' "$${cmd[@]}"; \
	printf '\n'; \
	"$${cmd[@]}"

test-libghostty-bootstrap:
	@$(UV) run --frozen --group dev pytest tools/tests/test_libghostty_bootstrap.py

.PHONY: test-dev-setup
test-dev-setup:
	@$(UV) run --frozen --group dev pytest tools/tests/test_dev_setup_wizard.py

test-stage-release-app-bundles:
	@$(UV) run --frozen --group dev pytest tools/tests/test_stage_release_app_bundles.py

test-assemble-app-bundle:
	@$(UV) run --frozen --group dev pytest tools/tests/test_assemble_app_bundle.py

ensure-tmux:
	@command -v tmux >/dev/null || { \
		command -v brew >/dev/null || { \
			echo "tmux is required for the pinned kwt contract tests" >&2; \
			exit 1; \
		}; \
		brew install tmux; \
	}

test-kwt-contract: ensure-kwt ensure-tmux bootstrap-libghostty
	@if [[ "$(SWIFT_SKIP_BUILD)" != "1" ]]; then \
		$(SWIFT) build --build-tests; \
	fi
	@GHOSTHUB_RUN_PINNED_KWT_CONTRACT_TESTS=1 \
		GHOSTHUB_KWT_CONTRACT_BINARY="$(KWT_BINARY_PATH)" \
		sh tools/run_with_timeout.sh 600 sh tools/run_swift_tests.sh \
			$(SWIFT) test --skip-build --filter PinnedKwtContractTests

# Bounds window redraws and checks activation-triggered settings and preview work.
test-activation-gate:
	@sh tools/run_swift_tests.sh $(SWIFT) test \
		--filter 'ActivationWorkGateTests|SettingsStoreTests/testRefreshingAnonymousUsageDataPublishesOnlyChanges|TerminalSurfacePreviewTests/testApplicationReactivationDefersParkedRenderingUntilKeySceneResume|TerminalSurfacePreviewTests/testReacquisitionWaitsForAvailableParkingWithoutPolling'

# Report input latency without enforcing machine-dependent timing thresholds.
.PHONY: benchmark-input
benchmark-input:
	@GHOSTHUB_BENCHMARK_INPUT=1 sh tools/run_swift_tests.sh $(SWIFT) test \
		--filter TerminalSurfaceViewInputTests/testInputLatencyBenchmark

.PHONY: screenshot-project-recovery
screenshot-project-recovery:
	@test -n "$(SCREENSHOT_PATH)" || { printf 'Set SCREENSHOT_PATH to an output PNG.\n' >&2; exit 2; }
	@GHOSTHUB_PROJECT_RECOVERY_SCREENSHOT="$(SCREENSHOT_PATH)" \
		sh tools/run_swift_tests.sh $(SWIFT) test --filter ProjectRecoveryScreenshotTests

.PHONY: screenshot-file-preview
screenshot-file-preview:
	@test -n "$(SCREENSHOT_DIR)" || { printf 'Set SCREENSHOT_DIR to an output directory.\n' >&2; exit 2; }
	@mkdir -p "$(SCREENSHOT_DIR)"
	@GHOSTHUB_FILE_PREVIEW_SCREENSHOT_DIR="$(SCREENSHOT_DIR)" \
		sh tools/run_swift_tests.sh $(SWIFT) test --filter FilePreviewScreenshotTests

.PHONY: screenshot-settings
screenshot-settings:
	@test -n "$(SCREENSHOT_DIR)" || { printf 'Set SCREENSHOT_DIR to an output directory.\n' >&2; exit 2; }
	@mkdir -p "$(SCREENSHOT_DIR)"
	@GHOSTHUB_SETTINGS_SCREENSHOT_DIR="$(SCREENSHOT_DIR)" \
		sh tools/run_swift_tests.sh $(SWIFT) test --filter SettingsScreenshotTests

.PHONY: screenshot-directory-browser
screenshot-directory-browser:
	@test -n "$(SCREENSHOT_DIR)" || { printf 'Set SCREENSHOT_DIR to an output directory.\n' >&2; exit 2; }
	@GHOSTHUB_DIRECTORY_SCREENSHOT_DIR="$(SCREENSHOT_DIR)" \
		sh tools/run_swift_tests.sh $(SWIFT) test --filter DirectoryBrowserViewTests

.PHONY: screenshot-worktree-flags
screenshot-worktree-flags:
	@test -n "$(SCREENSHOT_DIR)" || { printf 'Set SCREENSHOT_DIR to an output directory.\n' >&2; exit 2; }
	@mkdir -p "$(SCREENSHOT_DIR)"
	@GHOSTHUB_WORKTREE_FLAG_SCREENSHOT_DIR="$(SCREENSHOT_DIR)" \
		sh tools/run_swift_tests.sh $(SWIFT) test --filter WorktreeFlagViewTests

.PHONY: screenshot-t3
screenshot-t3:
	@test -n "$(SCREENSHOT_DIR)" || { printf 'Set SCREENSHOT_DIR to an output directory.\n' >&2; exit 2; }
	@mkdir -p "$(SCREENSHOT_DIR)"
	@GHOSTHUB_T3_SCREENSHOT_DIR="$(SCREENSHOT_DIR)" \
		sh tools/run_swift_tests.sh $(SWIFT) test --filter T3CodeScreenshotTests

# Essential workflow smoke for kwt inventory and ordinary tmux attachment.
test-essential-workflows: test-kwt-contract
	@set -euo pipefail; \
	for filter in \
		KwtInventoryClientTests \
		CommandHostResolverTests \
		TmuxAttachmentInfoTests \
		WorkspaceSidebarModelTests \
	; do \
		sh tools/run_with_timeout.sh 600 sh tools/run_swift_tests.sh \
			$(SWIFT) test --skip-build --filter $$filter; \
	done

test-ssh-authentication-live: bootstrap-libghostty ensure-kwt
	@test -n "$(GHOSTHUB_SSH_INTEGRATION_DESTINATION)" || \
		{ printf 'Set GHOSTHUB_SSH_INTEGRATION_DESTINATION=user@host\n' >&2; exit 2; }
	@GHOSTHUB_RUN_LIVE_INTEGRATION_TESTS=1 \
		GHOSTHUB_SSH_INTEGRATION_DESTINATION="$(GHOSTHUB_SSH_INTEGRATION_DESTINATION)" \
		GHOSTHUB_SSH_PROXYJUMP_INTEGRATION_DESTINATION="$(GHOSTHUB_SSH_PROXYJUMP_INTEGRATION_DESTINATION)" \
		GHOSTHUB_KWT_CONTRACT_BINARY="$(KWT_BINARY_PATH)" \
		sh tools/run_swift_tests.sh $(SWIFT) test \
			--filter KwtSSHLiveIntegrationTests

test-ssh-authentication-docker: bootstrap-libghostty ensure-kwt
	@GHOSTHUB_KWT_CONTRACT_BINARY="$(KWT_BINARY_PATH)" \
		sh tools/run_kwt_ssh_fixture.sh

.PHONY: clean
clean:
	rm -rf .build dist rust/target website/node_modules website/dist website/.astro docs/.venv

build: bootstrap-libghostty
	@$(SWIFT) build

.PHONY: swift-warning-hook
ifeq ($(shell uname -s),Darwin)
swift-warning-hook: swift-warning-check
else
swift-warning-hook:
	@printf '%s\n' 'Swift compiler checks require macOS; macOS CI runs this check.'
endif

# This gate is about warnings in Ghosthub's own Swift code. Ghostty's umbrella
# header deliberately omits the ghostty/vt headers, and clang only reports that
# while building the GhosttyKit module, so leaving it fatal made the gate pass
# or fail on whether the module cache happened to be warm.
swift-warning-check: bootstrap-libghostty
	@$(SWIFT) build --build-tests $(SWIFT_WARNING_FLAGS) -Xswiftc -warnings-as-errors \
		-Xcc -Wno-incomplete-umbrella

bootstrap-libghostty-release: LIBGHOSTTY_OPTIMIZE = ReleaseFast
bootstrap-libghostty-release: bootstrap-libghostty

check-libghostty-release: LIBGHOSTTY_OPTIMIZE = ReleaseFast
check-libghostty-release: check-libghostty

build-release: LIBGHOSTTY_OPTIMIZE = ReleaseFast
build-release: bootstrap-libghostty-release
	@$(SWIFT) build --configuration release --product "$(GHOSTHUB_APP)"

debug-app: LIBGHOSTTY_QUIET_NOOP = 1
debug-app: ensure-kwt ensure-kwt-variants bootstrap-libghostty
	@set -euo pipefail; \
	kwt_bin="$(KWT_BINARY_PATH)"; \
	if [[ -z "$$kwt_bin" || ! -x "$$kwt_bin" ]]; then \
		printf 'KWT_BINARY_PATH must name an executable kwt binary.\n' >&2; \
		exit 1; \
	fi; \
	bin_dir="$$($(SWIFT) build --show-bin-path)"; \
	$(SWIFT) build --product "$(GHOSTHUB_APP)" >/dev/null; \
	app_bin="$$bin_dir/$(GHOSTHUB_APP)"; \
	$(UV) run --frozen $(PYTHON) tools/assemble_app_bundle.py \
		--source-bin-dir "$$bin_dir" \
		--app-binary "$$app_bin" \
		--app-root "$(DEBUG_APP_PATH)" \
		--bundle-id "$(DEBUG_BUNDLE_ID)" \
		--display-name "$(GHOSTHUB_APP)" \
		--version "$(DEVELOPMENT_APP_VERSION)" \
		--build-version "$(RELEASE_BUILD_VERSION)" \
		--release-channel development \
		--development-version "$(DEVELOPMENT_VERSION_DESCRIPTION)" \
		--min-macos "$(RELEASE_MIN_MACOS)" \
		--icon-path "$(APP_ICON_PATH)" \
		--app-license-path "$(APP_LICENSE_PATH)" \
		--kwt-binary "$$kwt_bin" \
		--kwt-variants-dir "$(KWT_VARIANTS_DIR)" \
		--libghostty-share-dir "$(LIBGHOSTTY_SHARE_DIR)" \
		--third-party-licenses-dir "$(THIRD_PARTY_LICENSES_DIR)" \
		--copyright "$(APP_COPYRIGHT)" \
		--kwt-version "$(KWT_VERSION)" \
		--kwt-source-revision "$(KWT_SOURCE_REVISION)" \
		--remote-kwt-source-revision "$(KWT_REF)" >/dev/null; \
	$(call stamp_linked_sdk,$(DEBUG_APP_PATH)/Contents/MacOS/$(GHOSTHUB_APP)); \
	umask 077; \
	debug_entitlements="$$(mktemp "$${TMPDIR:-/tmp}/ghosthub-debug-entitlements.XXXXXX")"; \
	trap 'rm -f -- "$$debug_entitlements"' EXIT; \
	cp -f "$(APP_ENTITLEMENTS_PATH)" "$$debug_entitlements"; \
	plutil -insert 'com\.apple\.security\.cs\.disable-library-validation' \
		-bool true "$$debug_entitlements"; \
	plutil -insert 'com\.apple\.security\.get-task-allow' \
		-bool true "$$debug_entitlements"; \
	codesign --force --deep --options runtime \
		--entitlements "$$debug_entitlements" \
		--sign - "$(DEBUG_APP_PATH)" >/dev/null; \
	codesign --verify --deep --strict "$(DEBUG_APP_PATH)"; \
	printf 'Built debug app bundle: %s\n' "$(DEBUG_APP_PATH)"

release-app: LIBGHOSTTY_OPTIMIZE = ReleaseFast
release-app: ensure-kwt ensure-kwt-variants build-release
	@set -euo pipefail; \
	kwt_bin="$(KWT_BINARY_PATH)"; \
	if [[ -z "$$kwt_bin" || ! -x "$$kwt_bin" ]]; then \
		printf 'KWT_BINARY_PATH must name an executable kwt binary.\n' >&2; \
		exit 1; \
	fi; \
	bin_dir="$$($(SWIFT) build --configuration release --show-bin-path)"; \
	app_bin="$$bin_dir/$(GHOSTHUB_APP)"; \
	app_root="$(RELEASE_APP_PATH)"; \
	assemble_arguments=($(UV) run --frozen $(PYTHON) tools/assemble_app_bundle.py \
		--source-bin-dir "$$bin_dir" \
		--app-root "$$app_root" \
		--app-binary "$$app_bin" \
		--bundle-id "$(RELEASE_BUNDLE_ID)" \
		--display-name "$(GHOSTHUB_APP)" \
		--version "$(RELEASE_APP_VERSION)" \
		--build-version "$(RELEASE_BUILD_VERSION)" \
		--release-channel "$(RELEASE_CHANNEL)" \
		--min-macos "$(RELEASE_MIN_MACOS)" \
		--icon-path "$(APP_ICON_PATH)" \
		--app-license-path "$(APP_LICENSE_PATH)" \
		--kwt-binary "$$kwt_bin" \
		--kwt-variants-dir "$(KWT_VARIANTS_DIR)" \
		--libghostty-share-dir "$(LIBGHOSTTY_SHARE_DIR)" \
		--third-party-licenses-dir "$(THIRD_PARTY_LICENSES_DIR)" \
		--copyright "$(APP_COPYRIGHT)" \
		--kwt-version "$(KWT_VERSION)" \
		--kwt-source-revision "$(KWT_SOURCE_REVISION)" \
		--remote-kwt-source-revision "$(KWT_REF)"); \
	if [[ "$(RELEASE_CHANNEL)" == "stable" && "$(OFFICIAL_RELEASE)" != "1" ]]; then \
		local_version="$$($(PYTHON) tools/development_version.py --component local)"; \
		assemble_arguments+=(--development-version "$$local_version"); \
	fi; \
	if [[ "$(RELEASE_CHANNEL)" == "nightly" ]]; then \
		assemble_arguments+=( \
			--nightly-feed-url "$(NIGHTLY_SPARKLE_FEED_URL)" \
			--nightly-public-ed-key "$(NIGHTLY_SPARKLE_PUBLIC_ED_KEY)" \
			--source-revision "$(NIGHTLY_SOURCE_REVISION)" \
			--build-date "$(NIGHTLY_BUILD_DATE)" \
		); \
	fi; \
	"$${assemble_arguments[@]}" >/dev/null; \
	release_bin="$$app_root/Contents/MacOS/$(GHOSTHUB_APP)"; \
	$(call stamp_linked_sdk,$$release_bin); \
	codesign --force --sign - "$$release_bin"; \
	printf 'Built release app bundle: %s\n' "$(RELEASE_APP_PATH)"

run-release-app: release-app
	@open "$(RELEASE_APP_PATH)"

release-dmg: LIBGHOSTTY_OPTIMIZE = ReleaseFast
release-dmg:
	@RELEASE_APP_VERSION="$(RELEASE_APP_VERSION)" \
		./tools/build_release_dmg.sh

release-appcast:
	@RELEASE_APP_VERSION="$(RELEASE_APP_VERSION)" \
		./tools/generate_update_appcast.sh

nightly-app:
	@$(MAKE) release-app \
		RELEASE_CHANNEL=nightly \
		RELEASE_ROOT="$(NIGHTLY_RELEASE_ROOT)"

nightly-dmg:
	@RELEASE_CHANNEL=nightly \
		RELEASE_ROOT="$(NIGHTLY_RELEASE_ROOT)" \
		./tools/build_release_dmg.sh

nightly-appcast:
	@RELEASE_ROOT="$(NIGHTLY_RELEASE_ROOT)" \
		./tools/generate_nightly_update_appcast.sh

run-app: debug-app
	@set -euo pipefail; \
	app_bin="$(DEBUG_APP_PATH)/Contents/MacOS/$(GHOSTHUB_APP)"; \
	existing_pids="$$(pgrep -f "$$app_bin" || true)"; \
	if [[ -n "$$existing_pids" ]]; then \
		printf 'Stopping %s from this workspace: %s\n' "$(GHOSTHUB_APP)" "$$existing_pids"; \
		pkill -f "$$app_bin" || true; \
		sleep 1; \
	fi; \
	printf 'Opening app bundle: %s\n' "$(DEBUG_APP_PATH)"; \
	open -n "$(DEBUG_APP_PATH)"

swift-test: bootstrap-libghostty
	@set -euo pipefail; \
	cmd=(sh tools/run_swift_tests.sh $(SWIFT) test); \
	if [[ -n "$(SWIFT_TEST_FILTER)" ]]; then \
		cmd+=(--filter "$(SWIFT_TEST_FILTER)"); \
	fi; \
	printf 'Running:'; \
	printf ' %q' "$${cmd[@]}"; \
	printf '\n'; \
	"$${cmd[@]}"

.PHONY: test-herdr-core
test-herdr-core:
	@test -x "$(HERDR_CORE_BINARY)" || { echo 'Set HERDR_CORE_BINARY to an upstream herdr-core executable.' >&2; exit 1; }
	@GHOSTHUB_TEST_HERDR_CORE_BINARY="$(HERDR_CORE_BINARY)" $(MAKE) swift-test SWIFT_TEST_FILTER=TerminalSurfaceViewInputTests/testHerdrCore

.PHONY: test-rex
test-rex: bootstrap-libghostty ensure-kwt
	@test -x "$(REX_BINARY)" || { echo 'Set REX_BINARY to the rex command from Rex Server.' >&2; exit 1; }
	@if [[ "$(SWIFT_SKIP_BUILD)" != "1" ]]; then \
		$(SWIFT) build --build-tests; \
	fi
	@GHOSTHUB_TEST_REX_BINARY="$(REX_BINARY)" GHOSTHUB_TEST_KWT_BINARY="$(KWT_BINARY_PATH)" \
		GHOSTHUB_TEST_REX_REQUIRED=1 \
		sh tools/run_with_timeout.sh 300 sh tools/run_swift_tests.sh \
		$(SWIFT) test --skip-build --filter 'TerminalSurfaceViewInputTests/testRex' --no-parallel

test-tmux-attach: bootstrap-libghostty
	@set -euo pipefail; \
	if [[ "$(SWIFT_SKIP_BUILD)" != "1" ]]; then \
		$(SWIFT) build --build-tests; \
	fi; \
	sh tools/run_with_timeout.sh 600 sh tools/run_swift_tests.sh \
		$(SWIFT) test --skip-build --filter GhosthubTmuxTests; \
	sh tools/run_with_timeout.sh 600 sh tools/run_swift_tests.sh \
		$(SWIFT) test --skip-build --filter TmuxInjectionSmokeTests

.PHONY: test-zellij-attach
test-zellij-attach: bootstrap-libghostty
	@test -x "$(ZELLIJ_BINARY_PATH)" || \
		{ printf 'Set ZELLIJ_BINARY_PATH to a macOS Zellij executable.\n' >&2; exit 1; }
	@if [[ "$(SWIFT_SKIP_BUILD)" != "1" ]]; then \
		$(SWIFT) build --build-tests; \
	fi
	@GHOSTHUB_TEST_ZELLIJ="$(abspath $(ZELLIJ_BINARY_PATH))" \
		sh tools/run_with_timeout.sh 180 sh tools/run_swift_tests.sh \
		$(SWIFT) test --skip-build --filter TerminalSurfaceViewInputTests/testExistingZellijSessionAttachesByExactName

purge-test-tmux:
	@sh tools/purge_test_tmux.sh

python-test:
	@$(UV) run --frozen --group dev pytest

test: swift-test python-test

.PHONY: rust-build bootstrap-libghostty-vt test-libghostty-vt-build
bootstrap-libghostty-vt:
	@$(UV) run --frozen $(PYTHON) tools/build_libghostty_vt.py $(if $(RUST_TARGET),--target $(RUST_TARGET))

test-libghostty-vt-build:
	@$(UV) run --frozen --group dev pytest tools/tests/test_build_libghostty_vt.py

rust-build rust-test rust-lint: bootstrap-libghostty-vt
rust-test-fonts-live rust-test-kwt-live rust-test-kwt-pr-live \
rust-test-herdr-live rust-test-zellij-live rust-test-wsl-live \
rust-test-ssh-live rust-test-ssh-pr-live: bootstrap-libghostty-vt
ifeq ($(shell uname -s),Linux)
rust-build: export GHOSTHUB_KWT_BUNDLE ?= $(shell realpath -m -- "$(KWT_BINARY_PATH)")
rust-build: export GHOSTHUB_KWT_VARIANTS_DIR ?= $(shell realpath -m -- "$(KWT_VARIANTS_DIR)")
rust-build: ensure-kwt ensure-kwt-variants
endif
rust-build:
	@cd "$(RUST_DIR)" && $(CARGO) build --locked -p ghosthub-app

rust-format-check:
	@cd "$(RUST_DIR)" && $(CARGO) fmt --all --check

rust-test: ensure-node
	@cd "$(RUST_DIR)" && $(CARGO) test --workspace --locked

CAPTURE_SCENARIO ?= tools/rust_capture/sidebar.sh

.PHONY: rust-capture
rust-capture: ensure-kwt-variants
	@test -n "$(SCREENSHOT_DIR)" || { printf 'Set SCREENSHOT_DIR to an output directory.\n' >&2; exit 2; }
	@KWT_VARIANTS_DIR="$(KWT_VARIANTS_DIR)" sh tools/rust_capture/run.sh \
		"$(CAPTURE_SCENARIO)" "$(SCREENSHOT_DIR)"

.PHONY: rust-test-fonts-live
rust-test-fonts-live:
	@cd "$(RUST_DIR)" && $(CARGO) test --locked -p ghosthub-ui \
		native_linux_default_terminal_font_is_monospace -- --ignored

.PHONY: rust-test-kwt-live
rust-test-kwt-live: ensure-kwt
	@cd "$(RUST_DIR)" && GHOSTHUB_KWT_BUNDLE_TEST="$(shell realpath -m -- "$(KWT_BINARY_PATH)")" \
		$(CARGO) test --locked -p ghosthub-workspace --test native_kwt -- --ignored --skip pull_request_import_attaches_to_the_protected_native_socket

.PHONY: rust-test-kwt-pr-live
rust-test-kwt-pr-live: ensure-kwt
	@cd "$(RUST_DIR)" && GHOSTHUB_KWT_BUNDLE_TEST="$(shell realpath -m -- "$(KWT_BINARY_PATH)")" \
		$(CARGO) test --locked -p ghosthub-workspace --test native_kwt -- --ignored --exact pull_request_import_attaches_to_the_protected_native_socket

.PHONY: rust-test-herdr-live
rust-test-herdr-live:
	@test -n "$(HERDR_BINARY_PATH)" -a -f "$(HERDR_BINARY_PATH)" -a -x "$(HERDR_BINARY_PATH)" || \
		{ echo "Set HERDR_BINARY_PATH to a Linux Herdr executable" >&2; exit 1; }
	cd rust && GHOSTHUB_HERDR_TEST="$(shell realpath -m -- "$(HERDR_BINARY_PATH)")" \
		$(CARGO) test --locked -p ghosthub-workspace --test native_herdr -- --ignored

.PHONY: bootstrap-zellij-test
bootstrap-zellij-test:
	@cd "$(RUST_DIR)" && $(CARGO) install --locked --debug \
		--git https://github.com/zellij-org/zellij --rev $(ZELLIJ_TEST_REVISION) \
		--no-default-features --features vendored_curl \
		--root "$(abspath .build/zellij-test)" zellij

.PHONY: rust-test-zellij-live
rust-test-zellij-live:
	@test -n "$(ZELLIJ_BINARY_PATH)" -a -f "$(ZELLIJ_BINARY_PATH)" -a -x "$(ZELLIJ_BINARY_PATH)" || \
		{ echo "Run make bootstrap-zellij-test or set ZELLIJ_BINARY_PATH to a Linux Zellij executable" >&2; exit 1; }
	cd rust && GHOSTHUB_ZELLIJ_TEST="$(shell realpath -m -- "$(ZELLIJ_BINARY_PATH)")" \
		$(CARGO) test --locked -p ghosthub-workspace --test native_zellij -- --ignored

rust-test-wsl-live:
	@cd "$(RUST_DIR)" && $(CARGO) test-wsl-terminal-live
	@cd "$(RUST_DIR)" && $(CARGO) test-wsl-workspace-live

rust-test-ssh-controller-live:
	@cd "$(RUST_DIR)" && $(CARGO) test-ssh-controller-live

.PHONY: rust-test-ssh-live
REX_BINARY_PATH ?=
XDTOOL_BINARY_PATH ?= $(shell command -v xdotool 2>/dev/null)
.PHONY: rust-test-rex-live
rust-test-rex-live: export GHOSTHUB_KWT_BUNDLE ?= $(shell realpath -m -- "$(KWT_BINARY_PATH)")
rust-test-rex-live: export GHOSTHUB_KWT_VARIANTS_DIR ?= $(shell realpath -m -- "$(KWT_VARIANTS_DIR)")
rust-test-rex-live: export GHOSTHUB_REX_TEST = $(shell realpath -m -- "$(REX_BINARY_PATH)")
rust-test-rex-live: export GHOSTHUB_REX_APP_TEST ?= $(abspath $(RUST_DIR)/target/debug/ghosthub)
rust-test-rex-live: export GHOSTHUB_XDTOOL_TEST = $(shell realpath -m -- "$(XDTOOL_BINARY_PATH)")
rust-test-rex-live: rust-build
	@test -n "$(REX_BINARY_PATH)" -a -x "$(REX_BINARY_PATH)" || \
		{ echo "Set REX_BINARY_PATH to a Linux Rex server executable" >&2; exit 1; }
	@command -v Xvfb >/dev/null && test -n "$(XDTOOL_BINARY_PATH)" -a -x "$(XDTOOL_BINARY_PATH)" || \
		{ echo "Install Xvfb and xdotool, or set XDTOOL_BINARY_PATH" >&2; exit 1; }
	@cd "$(RUST_DIR)" && $(CARGO) test --locked -p ghosthub-app --lib native_ssh::rex:: -- --ignored --nocapture

rust-test-ssh-live: export GHOSTHUB_KWT_BUNDLE ?= $(shell realpath -m -- "$(KWT_BINARY_PATH)")
rust-test-ssh-live: export GHOSTHUB_HERDR_TEST = $(shell realpath -m -- "$(HERDR_BINARY_PATH)")
rust-test-ssh-live: export GHOSTHUB_ZELLIJ_TEST = $(shell realpath -m -- "$(ZELLIJ_BINARY_PATH)")
rust-test-ssh-live: export GHOSTHUB_KWT_VARIANTS_DIR ?= $(shell realpath -m -- "$(KWT_VARIANTS_DIR)")
rust-test-ssh-live: ensure-kwt ensure-kwt-variants
	@test -n "$(HERDR_BINARY_PATH)" -a -x "$(HERDR_BINARY_PATH)" || \
		{ echo "Set HERDR_BINARY_PATH to a Linux Herdr executable" >&2; exit 1; }
	@test -n "$(ZELLIJ_BINARY_PATH)" -a -x "$(ZELLIJ_BINARY_PATH)" || \
		{ echo "Set ZELLIJ_BINARY_PATH to a Linux Zellij executable" >&2; exit 1; }
	@cd "$(RUST_DIR)" && $(CARGO) test --locked -p ghosthub-app --lib native_ssh:: -- --ignored --skip imports_pull_requests_over_ssh --skip native_ssh::rex::

.PHONY: rust-test-ssh-pr-live
rust-test-ssh-pr-live: export GHOSTHUB_KWT_BUNDLE ?= $(shell realpath -m -- "$(KWT_BINARY_PATH)")
rust-test-ssh-pr-live: export GHOSTHUB_KWT_VARIANTS_DIR ?= $(shell realpath -m -- "$(KWT_VARIANTS_DIR)")
rust-test-ssh-pr-live: ensure-kwt ensure-kwt-variants
	@cd "$(RUST_DIR)" && $(CARGO) test --locked -p ghosthub-app --lib \
		native_ssh::kwt::pull_request::imports_pull_requests_over_ssh -- --ignored --exact --nocapture

rust-lint:
	@cd "$(RUST_DIR)" && $(CARGO) check --workspace --all-targets --locked
	@cd "$(RUST_DIR)" && $(CARGO) clippy --workspace --all-targets --locked -- -D warnings

rust-deny:
	@cd "$(RUST_DIR)" && $(CARGO) deny check

rust-check: rust-format-check rust-test rust-lint

smoke-test: bootstrap-libghostty
	@sh tools/run_swift_tests.sh \
		$(SWIFT) test --filter LibghosttyRuntimeSmokeTests

docs-build:
	@cd docs && $(UV) run --frozen ./zensical-docs.sh build

docs-serve:
	@cd docs && $(UV) run --frozen ./zensical-docs.sh serve

site-docs-serve:
	@cd website && ./scripts/run-uv.sh run --project docs --frozen zensical serve --config-file zensical.toml

reset-app-state:
	@set -euo pipefail; \
	if pgrep -x "$(GHOSTHUB_APP)" >/dev/null 2>&1; then \
		printf 'Error: %s is still running. Quit the app first.\n' "$(GHOSTHUB_APP)" >&2; \
		exit 1; \
	fi; \
	printf 'Resetting Ghosthub to first-run state...\n'; \
	for domain in "$(RELEASE_BUNDLE_ID)" "$(DEBUG_BUNDLE_ID)" \
	              "$(GHOSTHUB_APP)" "$(GHOSTHUB_APP)App"; do \
		defaults delete "$$domain" 2>/dev/null || true; \
	done; \
	find "$$HOME/Library/Preferences" -name 'ghosthub.settings.tests.*.plist' -delete 2>/dev/null || true; \
	find "$$HOME/Library/Preferences" -name 'ghosthub.settings.view.*.plist' -delete 2>/dev/null || true; \
	find "$$HOME/Library/Preferences" -name 'ghosthub.workspace.terminal.settings.*.plist' -delete 2>/dev/null || true; \
	rm -rf "$$HOME/.ghosthub"; \
	rm -rf "$$HOME/.config/ghosthub"; \
	rm -rf "$$HOME/Library/Caches/$(RELEASE_BUNDLE_ID)"; \
	rm -rf "$$HOME/Library/Caches/$(DEBUG_BUNDLE_ID)"; \
	rm -rf "$$HOME/Library/Caches/$(GHOSTHUB_APP)"; \
	rm -rf "$$HOME/Library/Saved Application State/$(RELEASE_BUNDLE_ID).savedState"; \
	rm -rf "$$HOME/Library/Saved Application State/$(DEBUG_BUNDLE_ID).savedState"; \
	rm -rf "$$HOME/Library/Saved Application State/$(GHOSTHUB_APP).savedState"; \
	printf 'Done. Deleted:\n'; \
	printf '  - UserDefaults for %s, %s, %s, %sApp\n' \
		"$(RELEASE_BUNDLE_ID)" "$(DEBUG_BUNDLE_ID)" "$(GHOSTHUB_APP)" "$(GHOSTHUB_APP)"; \
	printf '  - Leaked test preference plists\n'; \
	printf '  - ~/.ghosthub (database, logs, state)\n'; \
	printf '  - ~/.config/ghosthub (configuration)\n'; \
	printf '  - ~/Library/Caches (Ghosthub caches)\n'; \
	printf '  - Saved Application State (window positions/sizes)\n'

install-hooks:
	@if ! command -v prek >/dev/null 2>&1; then \
		echo "prek not found. Install with: brew install prek" >&2; \
		exit 1; \
	fi
	prek install -f

format:
	@if ! command -v swiftformat >/dev/null 2>&1; then \
		echo "swiftformat not found. Install the version pinned in mise.toml with 'mise install swiftformat', then run 'mise exec -- make format'." >&2; \
		exit 1; \
	fi
	swiftformat --quiet .

format-check:
	@if ! command -v swiftformat >/dev/null 2>&1; then \
		echo "swiftformat not found. Install the version pinned in mise.toml with 'mise install swiftformat', then run 'mise exec -- make format-check'." >&2; \
		exit 1; \
	fi
	swiftformat --lint $(if $(SWIFTFORMAT_CACHE),--cache "$(SWIFTFORMAT_CACHE)") .

# Workflow actions run at the commits in .github/workflows/actions.lock,
# including actions that other actions call. The organization requires
# SHA-pinned actions, and the lockfile is what satisfies that for nested refs.
# The version comes from constraints.ghActionsLock in renovate.json.
# Renovate uses the same version when it regenerates the lockfile after
# bumping an action.
GH_ACTIONS_LOCK_VERSION ?= $(shell sed -nE "s/^[[:space:]]*\"?ghActionsLock\"?:[[:space:]]*[\"']([^\"']*)[\"'].*/\1/p" renovate.json)

.PHONY: gh-actions-lock-install actions-lock actions-lock-check-local actions-lock-check

gh-actions-lock-install:
	@test -n "$(GH_ACTIONS_LOCK_VERSION)" || { echo "constraints.ghActionsLock is missing from renovate.json" >&2; exit 1; }
	@if [ "$$(gh actions-lock --version 2>/dev/null)" != "actions-lock version $(GH_ACTIONS_LOCK_VERSION)" ]; then \
		gh extension remove actions-lock >/dev/null 2>&1 || true; \
		gh extension install github/gh-actions-lock --pin $(GH_ACTIONS_LOCK_VERSION); \
	fi

# Keep SHA uses intact: GitHub requires matching lockfile keys. Tag-keyed
# aliases are insufficient.
actions-lock: gh-actions-lock-install
	gh actions-lock --no-interactive --no-narrow

# Offline check that every workflow action has a lockfile entry
actions-lock-check-local: gh-actions-lock-install
	gh actions-lock --verify-local

# Network check that the lockfile is complete and every locked commit is still valid
actions-lock-check: gh-actions-lock-install
	gh actions-lock --verify
