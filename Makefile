# m1 CLI — task runner: build/test/lint/fmt/clean/install, a cheap `smoke`
# check, and an aggregate `verify` gate. Thin wrappers over cargo so a green
# local run predicts a green CI run.

BIN := m1f
CARGO := cargo

.PHONY: all build release test lint fmt fmt-check clean install deps smoke verify dev

all: verify

build: SIGN_TARGET = target/debug/$(BIN)
build:
	$(CARGO) build
	@$(SIGN)

release: SIGN_TARGET = target/release/$(BIN)
release:
	$(CARGO) build --release
	@$(SIGN)

# `test-keys` gives the black-box tests their keychain in files; a release has none.
test:
	$(CARGO) test --all --locked --features test-keys

lint:
	$(CARGO) clippy --all-targets --locked --features test-keys -- -D warnings
	$(CARGO) clippy --locked -- -D warnings

fmt:
	$(CARGO) fmt --all

fmt-check:
	$(CARGO) fmt --all -- --check

clean:
	$(CARGO) clean

# `cargo install` ad-hoc signs, which gives the binary a *new* code identity
# every time. macOS scopes keychain "Always Allow" grants to that identity, so
# an unsigned reinstall silently revokes them and the next run prompts again.
# Re-signing with the stable shared identity keeps one grant valid across every
# future install.
#
# `--locked` builds from Cargo.lock. Without it `cargo install` ignores the
# lockfile and resolves the newest semver-compatible crates, which are not the
# versions the tests and `cargo audit` ran against.
install: SIGN_TARGET = $${CARGO_INSTALL_ROOT:-$$HOME/.cargo}/bin/$(BIN)
install:
	$(CARGO) install --path . --locked --force
	@$(SIGN)

deps:
	$(CARGO) fetch

# Cheap sanity checks needing no config or network, in a home of their own: version,
# help, the commands that need no profile, and an account command without --profile,
# which must be exit 2. The plain build must not hold the tests' names: grep exit 1
# ("not found") is the only pass; 0 (found) and 2 (grep failed) both fail.
SMOKE_HOME := $(CURDIR)/target/smoke
SMOKE_ENV := HOME=$(SMOKE_HOME) USERPROFILE=$(SMOKE_HOME) XDG_CONFIG_HOME=$(SMOKE_HOME)/.config
smoke: release
	@for v in M1F_TEST_KEYS M1F_TEST_PORTAL; do \
		code=0; grep -aq $$v ./target/release/$(BIN) || code=$$?; \
		case $$code in \
			1) ;; \
			0) echo "smoke: the plain build holds $$v"; exit 1 ;; \
			*) echo "smoke: ./target/release/$(BIN) could not be searched (grep exit $$code)"; exit 1 ;; \
		esac; \
	done
	@rm -rf $(SMOKE_HOME) && mkdir -p $(SMOKE_HOME)
	$(SMOKE_ENV) ./target/release/$(BIN) --version
	$(SMOKE_ENV) ./target/release/$(BIN) --help > /dev/null
	$(SMOKE_ENV) ./target/release/$(BIN) info > /dev/null
	$(SMOKE_ENV) ./target/release/$(BIN) mcp --list-tools > /dev/null
	$(SMOKE_ENV) ./target/release/$(BIN) profiles list --json > /dev/null
	@code=0; $(SMOKE_ENV) ./target/release/$(BIN) accounts list >/dev/null 2>&1 || code=$$?; \
		test $$code -eq 2 || { echo "smoke: an account command without --profile is exit $$code, not 2"; exit 1; }
	@echo "smoke ok"

verify: fmt-check lint test smoke

# Debug build re-signed with the same stable pk-cli-codesign identity, so the
# dev loop doesn't re-prompt either (see cli-common/scripts).
dev: SIGN_TARGET = target/debug/$(BIN)
dev:
	cargo build
	@$(SIGN)

# Shared re-signing step. No-ops with a note when the helper or identity is
# absent (CI, Linux, a fresh machine that hasn't run setup-dev-signing.sh).
define SIGN
if [ -x "$$HOME/Dev/cli-common/scripts/dev-sign.sh" ]; then \
	"$$HOME/Dev/cli-common/scripts/dev-sign.sh" "$(SIGN_TARGET)"; \
else echo "cli-common/scripts/dev-sign.sh not found — $(SIGN_TARGET) left ad-hoc signed"; fi
endef
